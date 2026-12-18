//! Sports fixture journeys through the actual native screen on a controlled clock.

use std::time::Duration;

use iptv_settings::{Settings, Target, Value, keys::SPORTS_ENABLED};
use nsh_core::{
    Checked, EventKind, EventPayload, PayloadValue, Size,
    platform::{Idiom, Os},
    prelude::px,
};
use nsh_engine::EngineConfig;

use crate::{AppHeadlessExt, Headless, browse_fixture::open_rail_item, personalization::step};

pub(super) fn has_text(screen: &nsh_testing::Screen, id: &str, value: &str) -> bool {
    screen.layout_nodes().into_iter().any(|node| {
        !node.hidden
            && node.test_id.as_deref() == Some(id)
            && node.text.is_some_and(|text| text.text.text == value)
    })
}

pub(super) fn wait_text(app: &mut Headless, id: &str, value: &str) {
    step(app.wait_until(value, Duration::from_secs(10), |screen| {
        has_text(screen, id, value)
    }));
}

pub(super) fn wait_panel_title(app: &mut Headless, title: &str) {
    step(app.wait_until(title, Duration::from_secs(10), |screen| {
        screen
            .accessibility(Some("id:menu-title"))
            .is_ok_and(|heading| heading.is_some_and(|heading| heading.name == title))
    }));
}

fn open(idiom: Idiom) -> Headless {
    open_state(idiom, "sports-guide")
}

fn open_state(idiom: Idiom, state: &str) -> Headless {
    let mut app = mount_state(idiom, state);
    wait_text(&mut app, "sports-focused-event", "Northport – Lake City");
    app
}

fn mount_state(idiom: Idiom, state: &str) -> Headless {
    let mut config = EngineConfig {
        viewport: Size::new(px(1280.0), px(720.0)),
        ..EngineConfig::new(iptv_app::mount_page_state(state).unwrap())
    };
    config.environment.idiom = idiom;
    config.environment.os = match idiom {
        Idiom::Tv | Idiom::Pad => Os::Android,
        _ => Os::Linux,
    };
    Headless::start_controlled(config).unwrap()
}

#[test]
fn team_rows_render_logos_and_keep_initials_for_missing_artwork() {
    let Some(_home) = isolated!() else { return };
    let mut app = open_state(Idiom::Desktop, "sports-guide-logos");
    step(app.fail_images("asset:/generated/missing-team-logo.png"));
    step(
        app.wait_until("two team logos", Duration::from_secs(3), |screen| {
            screen
                .layout_nodes()
                .iter()
                .filter(|node| !node.hidden && node.test_id.as_deref() == Some("sports-team-logo"))
                .count()
                == 2
        }),
    );
    wait_text(&mut app, "sports-team-initials", "EB");
    let screen = app.screen();
    assert!(!has_text(screen, "sports-team-initials", "NP"));
    assert!(!has_text(screen, "sports-team-initials", "LC"));
    assert!(has_text(screen, "sports-team-initials", "BV"));
    assert!(screen.matches("text:Northport").unwrap());
    assert!(screen.matches("text:Lake City").unwrap());
}

#[test]
fn timeline_gives_team_names_room_and_hides_unidentified_airings() {
    let Some(_home) = isolated!() else { return };
    let mut app = open_state(Idiom::Desktop, "sports-guide-logos");
    let team = "Milltown City Mariners";
    step(app.wait_until(team, Duration::from_secs(3), |screen| {
        screen.layout_nodes().iter().any(|node| {
            node.test_id.as_deref() == Some("sports-team-name")
                && node
                    .text
                    .as_ref()
                    .is_some_and(|text| text.text.text.replace('\n', " ") == team)
        })
    }));
    let screen = app.screen();
    assert!(!has_text(screen, "sports-team-name", "Other sports"));
    // Every team keeps a row; a game outside the visible hours is an edge chip.
    assert!(has_text(screen, "sports-team-name", "Summit"));
    assert!(screen.matches("id:sports-edge-chip").unwrap());
    assert!(screen.matches("id:sports-time-gap").unwrap());
    assert!(
        !screen
            .matches("id:sports-screen >> role:button[Game details]")
            .unwrap()
    );
    let next = "role:button[Next game]";
    assert!(screen.matches(next).unwrap());
    let nodes = screen.layout_nodes();
    let name = nodes
        .iter()
        .find(|node| {
            node.test_id.as_deref() == Some("sports-team-name")
                && node
                    .text
                    .as_ref()
                    .is_some_and(|text| text.text.text.replace('\n', " ") == team)
        })
        .unwrap()
        .bounds;
    let programs = nodes
        .iter()
        .find(|node| node.test_id.as_deref() == Some("sports-team-programs"))
        .unwrap()
        .bounds;
    assert!(name.size.width >= px(175.0));
    assert!(name.origin.x + name.size.width <= programs.origin.x);
    let layout = |screen: &nsh_testing::Screen, team: &str| {
        screen.layout_nodes().into_iter().find_map(|node| {
            let text = node.text?;
            (node.test_id.as_deref() == Some("sports-team-name")
                && text.text.text.replace('\n', " ") == team)
                .then_some((text.text.max_lines, text.text.ellipsize))
        })
    };
    assert_eq!(
        layout(screen, team),
        Some((2, nsh_core::EllipsizeMode::Clip))
    );
    // Rows run live games first, then by kickoff: Summit's later game is last.
    for _ in 0..8 {
        if has_text(app.screen(), "sports-focused-event", "Northport – Summit") {
            break;
        }
        step(app.press_key("down"));
    }
    wait_text(&mut app, "sports-focused-event", "Northport – Summit");
    wait_text(&mut app, "sports-team-name", "Summit");
    step(app.press(next));
    wait_text(
        &mut app,
        "sports-focused-event",
        "East Bay – Milltown City Mariners",
    );
    step(app.wait_until(
        "both full names and the focused header",
        Duration::from_secs(3),
        |screen| {
            layout(screen, team).is_some() && matches!(layout(screen, "East Bay"), Some((0, _)))
        },
    ));
}

#[test]
fn timeline_draws_the_now_rule_behind_game_text() {
    let Some(_home) = isolated!() else { return };
    let app = open_state(Idiom::Desktop, "sports-guide");
    let nodes = app.screen().layout_nodes();
    let index = |id| {
        nodes
            .iter()
            .position(|node| node.test_id.as_deref() == Some(id))
    };
    assert!(index("sports-now-rule").unwrap() < index("sports-game").unwrap());
    assert!(nodes.iter().any(|node| {
        node.test_id.as_deref() == Some("sports-game-title")
            && node.text.as_ref().is_some_and(|title| {
                title.text.max_lines == 2
                    && title.text.text.contains("Northport")
                    && title.text.text.contains("Lake City")
            })
    }));
}

#[test]
fn a_game_outside_the_visible_hours_is_an_edge_chip_that_jumps_to_it() {
    let Some(_home) = isolated!() else { return };
    check_edge_chip(Idiom::Desktop);
}

#[test]
fn tablet_arrows_share_the_game_row() {
    let Some(_home) = isolated!() else { return };
    check_edge_chip(Idiom::Pad);
    let mut app = open_state(Idiom::Pad, "sports-guide-overlap");
    step(app.set_viewport(Size::new(px(500.0), px(450.0))));
    let screen = app.screen();
    let row = "id:sports-team-row >> nth=0";
    let bounds = |selector: &str| {
        let node = screen
            .layout(&format!("{row} >> {selector}"))
            .unwrap()
            .unwrap();
        assert!(
            !node.hidden && node.bounds.size.width >= px(48.0),
            "{selector} {:?}",
            node.bounds
        );
        node.bounds
    };
    let before = bounds("role:button[/^Northport – Pine Ridge/]");
    let game = bounds("role:cell[/^Northport – Lake City/]");
    let after = bounds("id:sports-edge-chip >> nth=1");
    assert!(after.origin.x + after.size.width <= px(500.0));
    assert!(before.origin.x + before.size.width <= game.origin.x);
    assert!(game.origin.x + game.size.width <= after.origin.x);
}

fn check_edge_chip(idiom: Idiom) {
    let mut app = open_state(idiom, "sports-guide-logos");
    wait_text(&mut app, "sports-team-name", "Summit");
    let chip = "id:sports-edge-chip";
    let screen = app.screen();
    assert!(screen.matches(chip).unwrap());
    assert!(screen.matches("id:sports-edge-chip >> text:›").unwrap());
    let nodes = screen.layout_nodes();
    let chips = nodes
        .iter()
        .filter(|node| !node.hidden && node.test_id.as_deref() == Some("sports-edge-chip"));
    let mut same_lane = 0;
    for chip in chips {
        if idiom == Idiom::Pad {
            assert!(chip.bounds.size.width >= px(48.0), "{:?}", chip.bounds);
        }
        for game in nodes.iter().filter(|node| {
            !node.hidden
                && node.test_id.as_deref() == Some("sports-game")
                && (node.bounds.origin.y.0 - chip.bounds.origin.y.0).abs() < 2.0
        }) {
            same_lane += 1;
            assert!(
                game.bounds.origin.x + game.bounds.size.width <= chip.bounds.origin.x
                    || chip.bounds.origin.x + chip.bounds.size.width <= game.bounds.origin.x,
                "the arrow and visible game must have separate boxes: {:?} and {:?}",
                chip.bounds,
                game.bounds,
            );
        }
    }
    assert!(
        same_lane > 0,
        "the fixture needs an arrow beside a visible game"
    );

    assert!(
        screen
            .matches("role:button[/^Northport – Summit · /]")
            .unwrap(),
        "the chip names its game for a screen reader"
    );
    assert!(
        !screen
            .matches("id:sports-game >> text:Northport – Summit")
            .unwrap(),
        "the game itself is out of view"
    );
    step(app.press("id:sports-edge-chip >> nth=0"));
    wait_text(&mut app, "sports-focused-event", "Northport – Summit");
    step(
        app.wait_until("the game in view", Duration::from_secs(3), |screen| {
            screen
                .matches("id:sports-game >> text:Northport – Summit")
                .unwrap()
        }),
    );
}

#[test]
fn the_game_panel_scrolling_area_ends_above_its_footer_at_both_text_sizes() {
    let Some(_home) = isolated!() else { return };
    for font_scale in [1.0, 1.3] {
        let mut config = EngineConfig {
            viewport: Size::new(px(960.0), px(540.0)),
            ..EngineConfig::new(iptv_app::mount_page_state("sports-guide-details").unwrap())
        };
        config.environment.idiom = Idiom::Tv;
        config.environment.os = Os::Android;
        config.environment.font_scale = font_scale;
        let mut app = Headless::start_controlled(config).unwrap();
        let score = "role:menuitem[/^Show the score/]";
        for _ in 0..8 {
            if app
                .screen()
                .accessibility_state(score)
                .is_ok_and(|state| state.selected)
            {
                break;
            }
            step(app.press_key("down"));
        }
        let screen = app.screen();
        assert!(screen.accessibility_state(score).unwrap().selected);
        let row = screen.layout(score).unwrap().unwrap();
        let viewport = screen.layout("id:menu-scroll-viewport").unwrap().unwrap();
        let hint = screen.layout("id:menu-hint").unwrap().unwrap();
        assert!(!row.hidden && !row.clipped && !hint.hidden);
        assert!(row.bounds.origin.y + row.bounds.size.height <= hint.bounds.origin.y);
        assert!(viewport.bounds.origin.y + viewport.bounds.size.height <= hint.bounds.origin.y);
    }
}

#[test]
fn overlapping_listings_keep_team_and_game_focus_in_a_single_row() {
    let Some(_home) = isolated!() else { return };
    let mut app = open_state(Idiom::Desktop, "sports-guide-overlap");
    step(app.set_environment("130% text", |env| env.font_scale = 1.3));
    wait_text(&mut app, "sports-team-name", "Northport");
    step(app.wait_for("role:button[/^Northport – Pine Ridge · /]"));
    let nodes = app.screen().layout_nodes();
    let name = nodes
        .iter()
        .find(|node| {
            node.test_id.as_deref() == Some("sports-team-name")
                && node
                    .text
                    .as_ref()
                    .is_some_and(|text| text.text.text == "Northport")
        })
        .unwrap();
    let column = nodes.iter().find(|node| node.id == name.parent).unwrap();
    let programs = nodes
        .iter()
        .find(|node| {
            node.parent == column.parent && node.test_id.as_deref() == Some("sports-team-programs")
        })
        .unwrap();
    let mut games: Vec<_> = nodes
        .iter()
        .filter(|node| {
            node.parent == programs.id
                && !node.hidden
                && node.test_id.as_deref() == Some("sports-game")
        })
        .collect();
    // The selected game paints last. Navigate and activate by kickoff order.
    games.sort_by(|a, b| a.bounds.origin.x.0.total_cmp(&b.bounds.origin.x.0));
    let [first, second] = games.as_slice() else {
        panic!("the Northport row should contain exactly two games");
    };
    assert_eq!(column.bounds.origin.y, programs.bounds.origin.y);
    assert_eq!(column.bounds.size.height, programs.bounds.size.height);
    assert_eq!(first.bounds.origin.y, second.bounds.origin.y);
    assert!(second.bounds.origin.x < first.bounds.origin.x + first.bounds.size.width);

    let chip = nodes
        .iter()
        .find(|node| {
            node.test_id.as_deref() == Some("sports-edge-chip")
                && !node.hidden
                && nodes.iter().any(|child| {
                    child.parent == node.id
                        && child
                            .text
                            .as_ref()
                            .is_some_and(|text| text.text.text == "‹")
                })
                && nodes
                    .iter()
                    .any(|lane| lane.id == node.parent && lane.parent == programs.id)
        })
        .expect("the Northport row also offers its earlier game");
    for game in [first, second] {
        let overlap = chip.bounds.intersect(&game.bounds);
        assert!(
            overlap.size.width <= px(0.0) || overlap.size.height <= px(0.0),
            "the earlier game chip must leave both visible games unobstructed"
        );
    }

    step(app.press_key("right"));
    wait_text(&mut app, "sports-focused-event", "Lake City – Northport");
    step(app.press_key("left"));
    wait_text(&mut app, "sports-focused-event", "Northport – Lake City");
    app.engine().control().dispatch_event(
        second.id,
        EventKind::AccessibilityAction,
        EventPayload::Map(vec![("actionName", PayloadValue::Str("longpress".into()))]),
    );
    wait_panel_title(&mut app, "Lake City – Northport");
}

#[test]
fn each_team_has_one_timeline_row_in_today_favorites_and_league() {
    let Some(_home) = isolated!() else { return };
    for (state, league, teams) in [
        (
            "sports-guide-overlap-football",
            "NFL",
            &["Northport", "Lake City", "Bayview"][..],
        ),
        (
            "sports-guide-overlap-soccer",
            "Premier League",
            &[
                "Eastmere Athletic",
                "Thornwick United",
                "Wrenfield Wanderers",
                "Calderby Rovers",
            ][..],
        ),
    ] {
        let mut app = mount_state(Idiom::Tv, state);
        for group in [league, "Today", "Favorites"] {
            let tab = format!("id:sports-groups >> role:tab[{group}]");
            step(app.press(&tab));
            step(app.wait_for(&format!("role:grid[{group}]")));

            let screen = app.screen();
            for team in teams {
                let selector = format!("id:sports-team-row >> role:button[{team}]");
                assert_eq!(screen.count(&selector).unwrap(), 1, "{team} in {group}");
            }
            let nodes = screen.layout_nodes();
            for programs in nodes.iter().filter(|node| {
                !node.hidden && node.test_id.as_deref() == Some("sports-team-programs")
            }) {
                let mut games = nodes.iter().filter(|node| {
                    node.parent == programs.id
                        && !node.hidden
                        && node.test_id.as_deref() == Some("sports-game")
                });
                if let Some(first) = games.next() {
                    assert!(
                        games.all(|game| game.bounds.origin.y == first.bounds.origin.y),
                        "stacked games in {group} ({league})"
                    );
                }
            }
        }
    }
}

#[test]
fn remote_skips_certified_gap_and_returns_to_the_same_game() {
    let Some(_home) = isolated!() else { return };
    let mut app = open(Idiom::Tv);
    step(app.press_key("right"));
    wait_text(&mut app, "sports-focused-event", "Northport – Summit");
    step(app.wait_for("id:sports-preview >> text:Arena 1"));

    step(app.press_key("enter"));
    wait_text(&mut app, "menu-title", "Northport – Summit");
    step(app.press_key("escape"));
    step(app.wait_for_gone("id:menu-title", Duration::from_secs(3)));
    wait_text(&mut app, "sports-focused-event", "Northport – Summit");
    step(app.wait_for("id:sports-preview >> text:Arena 1"));
}

#[test]
fn selecting_a_future_team_keeps_its_game_in_view_after_details_close() {
    let Some(_home) = isolated!() else { return };
    let mut app = open(Idiom::Desktop);
    step(app.press_key("right"));
    let team = "id:sports-timeline >> role:button[Summit]";
    step(app.wait_for(team));
    step(app.press(team));
    wait_text(&mut app, "menu-title", "Northport – Summit");

    step(app.press("id:menu-panel >> role:button[Back]"));
    step(app.wait_for_gone("id:menu-title", Duration::from_secs(3)));
    step(app.wait_for("id:sports-timeline >> role:cell[/Northport – Summit/]"));
}

#[test]
fn scores_toggle_shows_scores_in_the_timeline_and_hides_them_again() {
    let Some(_home) = isolated!() else { return };
    let mut app = open(Idiom::Desktop);
    let shown = "id:sports-game >> text:/68–64/";
    assert!(!app.screen().matches(shown).unwrap());
    let cell_bounds = |app: &Headless| {
        app.screen()
            .layout_nodes()
            .into_iter()
            .filter(|cell| cell.test_id.as_deref() == Some("sports-game"))
            .map(|cell| cell.bounds)
            .collect::<Vec<_>>()
    };
    let before = cell_bounds(&app);
    assert!(!before.is_empty());

    step(app.press("role:button[Show scores]"));
    step(app.wait_for(shown));
    assert_eq!(cell_bounds(&app), before);
    step(app.press("role:button[Hide scores]"));
    step(app.wait_for_gone(shown, Duration::from_secs(3)));
}

#[test]
fn late_join_choice_keeps_scores_hidden_and_focuses_live() {
    let Some(_home) = isolated!() else { return };
    let mut app = open(Idiom::Desktop);
    assert!(!app.screen().matches("text:/68–64/").unwrap());
    step(app.press_key("enter"));
    let start_over = "id:sports-start-over >> role:button[Start from beginning]";
    step(app.wait_for(start_over));
    step(app.wait_for("id:sports-start-over >> role:button[Watch live]"));
    assert!(
        app.screen()
            .accessibility_state("id:sports-start-over >> role:button[Watch live]")
            .unwrap()
            .selected
    );
    let title = app
        .screen()
        .layout_nodes()
        .into_iter()
        .find(|node| node.test_id.as_deref() == Some("sports-details-title"))
        .expect("the late-join matchup title");
    assert_eq!(title.text.expect("title text").text.max_lines, 4);
    assert!(!app.screen().matches("label:/68–64/").unwrap());
    step(app.press_key("escape"));
    step(app.wait_for_gone("id:sports-start-over", Duration::from_secs(3)));
    wait_text(&mut app, "sports-focused-event", "Northport – Lake City");
}

#[test]
fn portrait_game_panel_keeps_back_in_view_and_the_selected_game() {
    let Some(_home) = isolated!() else { return };
    let mut app = open(Idiom::Desktop);
    step(app.set_viewport(Size::new(px(360.0), px(420.0))));
    let game = "id:sports-agenda-events >> role:button[Northport – Lake City]";
    step(app.wait_for(game));
    step(app.long_press(game));
    wait_text(&mut app, "menu-title", "Northport – Lake City");
    wait_text(&mut app, "menu-kicker", "NBA");

    let layout =
        |app: &Headless, selector: &str| app.screen().layout(selector).unwrap().unwrap().bounds;
    let back = "id:menu-panel >> role:button[Back]";
    let shown = layout(&app, back);
    assert!(shown.origin.y.0 + shown.size.height.0 <= 420.0);
    assert!(shown.origin.x.0 + shown.size.width.0 <= 360.0);
    let panel = layout(&app, "id:menu-panel");
    assert!(
        panel.size.width.0 <= 360.0,
        "the panel fits a narrow screen"
    );
    step(app.press(back));
    step(app.wait_for_gone("id:menu-title", Duration::from_secs(3)));
    assert!(app.screen().accessibility_state(game).unwrap().selected);
}

#[test]
fn group_and_team_menus_reorder_hide_and_restore_entries_by_identity() {
    let Some(_home) = isolated!() else { return };
    let mut app = open(Idiom::Desktop);
    let team = "role:button[Northport]";
    let group = "id:sports-groups >> role:tab[NBA]";
    let favorites = "id:sports-groups >> role:tab[Favorites]";
    let options = |label| format!("id:menu-panel >> role:menuitem[{label}]");
    let y = |app: &Headless, selector: &str| {
        app.screen()
            .layout(selector)
            .unwrap()
            .unwrap()
            .bounds
            .origin
            .y
    };

    step(app.wait_for(favorites));
    step(app.wait_for(team));
    let before = y(&app, team);
    step(app.right_click(team));
    step(app.press(&options("Move up")));
    step(app.wait_for_gone("id:menu-title", Duration::from_secs(3)));
    assert!(y(&app, team) < before);
    step(app.long_press(team));
    step(app.press(&options("Hide team")));
    step(app.wait_for_gone(team, Duration::from_secs(3)));

    step(app.right_click(group));
    step(app.press(&options("Hide group")));
    step(app.wait_for_gone(group, Duration::from_secs(3)));
    step(app.long_press(favorites));
    step(app.press(&options("Manage hidden items")));
    step(app.press(&options("Show NBA")));
    step(app.wait_for(group));
    step(app.long_press(favorites));
    step(app.press(&options("Manage hidden items")));
    step(app.press(&options("Show Northport")));
    step(app.press(group));
    step(app.wait_for(team));
}

#[test]
fn the_compact_rail_reveals_remote_focus_and_team_options_preserve_game_details() {
    let Some(_home) = isolated!() else { return };
    let mut app = open(Idiom::Desktop);
    step(app.set_viewport(Size::new(px(390.0), px(740.0))));
    let options = "role:button[More options for Northport – Summit]";
    step(app.wait_for(options));
    let settings = "id:sports-navigation-rail >> role:tab[Settings]";
    assert!(
        app.screen()
            .layout(settings)
            .unwrap()
            .is_some_and(|tab| tab.clipped)
    );
    step(app.press_key("left"));
    step(app.press_key("left"));
    for _ in 0..6 {
        step(app.press_key("down"));
    }
    step(app.wait_until(
        "focused destination is visible",
        Duration::from_secs(3),
        |screen| {
            screen
                .layout(settings)
                .unwrap()
                .is_some_and(|tab| !tab.hidden && !tab.clipped)
        },
    ));
    // Return through the Sports tab and to the upcoming game's own actions.
    for _ in 0..6 {
        step(app.press_key("up"));
    }
    step(app.press_key("right"));
    step(app.press(options));
    wait_text(&mut app, "menu-title", "Northport – Summit");
    let team = "id:menu-panel >> role:menuitem[Team options]";
    step(app.press(team));
    let hide = "id:menu-panel >> role:menuitem[Hide team]";
    step(app.wait_for(hide));
    assert!(
        !app.screen()
            .matches("id:menu-panel >> role:menuitem[Move up]")
            .unwrap()
    );
    step(app.press("id:menu-panel >> role:button[Back]"));
    wait_text(&mut app, "menu-title", "Northport – Summit");
    step(app.press(team));
    step(app.press(hide));
    step(app.wait_for_gone("id:menu-title", Duration::from_secs(3)));
    // The hide has landed once Manage hidden items offers Northport back.
    // Summit is still shown, so the game stays listed (owner decision 24:
    // a game leaves only when all its teams are hidden, in every layout).
    let favorites = "id:sports-agenda-groups >> role:tab[Favorites]";
    step(app.long_press(favorites));
    step(app.press("id:menu-panel >> role:menuitem[Manage hidden items]"));
    step(app.wait_for("id:menu-panel >> role:menuitem[Show Northport]"));
    step(app.press_key("escape"));
    wait_text(&mut app, "menu-title", "Favorites");
    step(app.press_key("escape"));
    step(app.wait_for_gone("id:menu-title", Duration::from_secs(3)));
    // The long press selected Favorites; back to the group the game is in.
    step(app.press("id:sports-agenda-groups >> role:tab[NBA]"));
    step(app.wait_for(options));
    step(app.wait_for("role:button[Bayview – Red Valley]"));

    // The agenda names no team, so the game's menu must pick the one still
    // shown: Team options is about Summit, and hiding it, the last team,
    // is what removes the game.
    step(app.press(options));
    wait_text(&mut app, "menu-title", "Northport – Summit");
    step(app.press(team));
    wait_text(&mut app, "menu-title", "Summit");
    step(app.press(hide));
    step(app.wait_for_gone(options, Duration::from_secs(3)));
    step(app.wait_for("role:button[Bayview – Red Valley]"));
}

#[test]
fn rotating_to_the_agenda_keeps_a_game_with_one_hidden_team_and_its_focus() {
    let Some(_home) = isolated!() else { return };
    let mut app = open(Idiom::Desktop);
    let team = "role:button[Lake City]";
    step(app.wait_for(team));
    step(app.right_click(team));
    step(app.press("id:menu-panel >> role:menuitem[Hide team]"));
    step(app.wait_for_gone(team, Duration::from_secs(3)));
    wait_text(&mut app, "sports-focused-event", "Northport – Lake City");

    // Northport is still shown, so the agenda lists the game too, with the
    // focus where it was (owner decision 24: one rule in both layouts).
    step(app.set_viewport(Size::new(px(390.0), px(740.0))));
    let game = "id:sports-agenda-events >> role:button[Northport – Lake City]";
    step(app.wait_until(
        "the game with one hidden team keeps the focus in the agenda",
        Duration::from_secs(3),
        |screen| {
            screen
                .accessibility_state(game)
                .is_ok_and(|state| state.selected)
        },
    ));
}

#[test]
fn espn_is_named_at_the_native_fixture_consent_prompt() {
    fn here() {}
    let Some(home) = crate::isolated::run_with_env(
        std::any::type_name_of_val(&here),
        &[
            ("PATINA_SPORTS_HUB", "1"),
            ("PATINA_TEST_SPORTS_FIXTURES", "0"),
        ],
    ) else {
        return;
    };
    let mut settings = iptv_settings::Settings::new();
    settings
        .set(
            iptv_settings::keys::SPORTS_ESPN_FIXTURES.as_str(),
            iptv_settings::Value::Bool(false),
        )
        .unwrap();
    std::fs::create_dir_all(home.data_dir()).unwrap();
    std::fs::write(
        home.data_dir().join("settings.json"),
        settings.to_json_string(),
    )
    .unwrap();
    let config = EngineConfig {
        viewport: Size::new(px(1280.0), px(720.0)),
        ..EngineConfig::new(nsh_core::element::Root::of::<iptv_app::App>())
    };
    let mut app = Headless::start_controlled(config).unwrap();
    step(app.press("id:wizard-welcome-sports"));
    step(app.wait_for("id:sports-fixture-consent >> text:Enable fixture data from ESPN?"));
    step(app.wait_for("id:sports-empty >> text:Sports schedules and scores are off"));
    let cancel = "id:sports-fixture-consent >> role:button[Cancel]";
    assert!(app.screen().accessibility_state(cancel).unwrap().selected);
    step(app.press_key("home"));
    step(app.press_key("/"));
    assert!(app.screen().matches("id:sports-fixture-consent").unwrap());
    assert!(!app.screen().matches("id:search-screen").unwrap());
    step(app.press(cancel));
    step(app.wait_for_gone("id:sports-fixture-consent", Duration::from_secs(3)));
    step(app.wait_for("id:wizard-welcome-sports"));
}

#[test]
fn fixture_browsing_starts_enabled_and_back_returns_to_setup() {
    fn here() {}
    let Some(home) = crate::isolated::run_with_env(
        std::any::type_name_of_val(&here),
        &[
            ("PATINA_SPORTS_HUB", "1"),
            ("PATINA_TEST_SPORTS_FIXTURES", "1"),
            ("IPTV_TEST_DEVICE_SIGNALS", "1"),
            ("IPTV_TEST_PLATFORM", "android"),
        ],
    ) else {
        return;
    };
    let config = EngineConfig {
        viewport: Size::new(px(390.0), px(760.0)),
        ..EngineConfig::new(nsh_core::element::Root::of::<iptv_app::App>())
    };
    let mut app = Headless::start_controlled(config).unwrap();
    step(app.wait_for("id:wizard-welcome-add"));
    crate::device_signals::report(&mut app, "phone", true, false);
    step(app.wait_for("id:wizard-welcome-sports"));
    step(app.press("id:wizard-welcome-sports"));
    let schedule_only = "Not on your channels";
    wait_text(&mut app, "sports-agenda-watch-state", schedule_only);
    let nba = "id:sports-agenda-groups >> role:tab[NBA]";
    step(app.press(nba));
    step(
        app.wait_until("NBA is selected", Duration::from_secs(3), |screen| {
            screen
                .accessibility_state(nba)
                .is_ok_and(|tab| tab.selected)
        }),
    );
    wait_text(&mut app, "sports-agenda-watch-state", schedule_only);
    step(app.wait_for("id:sports-screen >> role:button[Add a playlist]"));
    assert!(
        !app.screen()
            .matches("id:sports-agenda-actions >> role:button[/^(Enable|Disable) fixture data$/]")
            .unwrap()
    );
    let game = "id:sports-agenda-events >> role:button[Northport – Lake City]";
    step(app.press(game));
    assert!(!app.screen().matches("id:sports-fixture-consent").unwrap());
    wait_text(&mut app, "menu-title", "Northport – Lake City");
    step(app.wait_for(
        "id:menu-panel >> text:None of your channels lists this game. Your provider may not carry it.",
    ));
    assert!(
        !app.screen()
            .matches("id:menu-panel >> role:menuitem[/Verified/]")
            .unwrap()
    );
    step(app.press("id:menu-panel >> role:button[Back]"));
    step(app.wait_for_gone("id:menu-title", Duration::from_secs(3)));

    step(app.press("id:sports-corner-back"));
    step(app.wait_for_gone("id:sports-screen", Duration::from_secs(3)));
    step(app.wait_for("id:wizard-welcome-sports"));
    crate::device_signals::report(&mut app, "tablet", false, false);
    assert!(app.screen().matches("id:wizard-welcome-sports").unwrap());

    step(app.press("id:wizard-welcome-sports"));
    step(app.press("id:sports-screen >> role:button[Settings]"));
    let setting = "id:settings-content >> role:switch[/^ESPN schedules and scores/]";
    step(app.wait_for(setting));
    assert_eq!(
        app.screen().accessibility_state(setting).unwrap().checked,
        Some(Checked::True)
    );
    let blocked = home.data_dir().join("settings.json.tmp");
    std::fs::create_dir(&blocked).unwrap();
    step(app.press(setting));
    step(
        app.wait_for("text:Settings could not be saved. Check storage permissions and try again."),
    );
    assert_eq!(
        app.screen().accessibility_state(setting).unwrap().checked,
        Some(Checked::False)
    );
    std::fs::remove_dir(&blocked).unwrap();

    step(app.press("id:settings-content >> role:button[Close]"));
    step(app.wait_for_gone("id:settings-screen", Duration::from_secs(3)));
    let cancel = "id:sports-fixture-consent >> role:button[Cancel]";
    step(app.press(cancel));
    step(app.wait_for("id:wizard-welcome-sports"));
    step(app.press("id:wizard-welcome-sports"));
    step(app.press("id:sports-fixture-consent >> role:button[Enable fixture data]"));
    wait_text(&mut app, "sports-agenda-watch-state", schedule_only);
}

#[test]
fn fixture_only_setup_recovers_when_the_first_response_is_unavailable() {
    fn here() {}
    let Some(_home) = crate::isolated::run_with_env(
        std::any::type_name_of_val(&here),
        &[
            ("PATINA_SPORTS_HUB", "1"),
            ("PATINA_TEST_SPORTS_FIXTURES", "unavailable"),
        ],
    ) else {
        return;
    };
    let config = EngineConfig {
        viewport: Size::new(px(1280.0), px(720.0)),
        ..EngineConfig::new(nsh_core::element::Root::of::<iptv_app::App>())
    };
    let mut app = Headless::start_controlled(config).unwrap();
    step(app.press("id:wizard-welcome-sports"));
    step(app.wait_for("id:sports-empty >> text:Sports fixtures are unavailable"));
    step(app.wait_for("id:sports-screen >> role:button[Update fixtures]"));
    step(app.wait_for("id:sports-screen >> role:button[Add a playlist]"));
}

fn explore_layout_fixture(
    here: &str,
    fixtures: &str,
    idiom: Idiom,
) -> Option<(crate::isolated::Home, Headless)> {
    let home = crate::isolated::run_with_env(
        here,
        &[
            ("PATINA_SPORTS_HUB", "1"),
            ("PATINA_TEST_SPORTS_FIXTURES", fixtures),
            ("IPTV_TEST_DEVICE_SIGNALS", "1"),
            ("IPTV_TEST_PLATFORM", "android"),
        ],
    )?;
    let (width, height, form) = if idiom == Idiom::Tv {
        (960.0, 540.0, "tv")
    } else {
        (800.0, 1280.0, "tablet")
    };
    let mut config = EngineConfig {
        viewport: Size::new(px(width), px(height)),
        ..EngineConfig::new(nsh_core::element::Root::of::<iptv_app::App>())
    };
    config.environment.idiom = idiom;
    config.environment.os = Os::Android;
    config.environment.font_scale = 1.3;
    let mut app = Headless::start_controlled(config).unwrap();
    step(app.wait_for("id:wizard-welcome-add"));
    crate::device_signals::report(&mut app, form, false, idiom == Idiom::Tv);
    step(app.press("id:wizard-welcome-sports"));
    Some((home, app))
}

#[test]
fn fixture_only_actions_fit_the_portrait_tablet_at_large_text() {
    fn here() {}
    let Some((_home, mut app)) =
        explore_layout_fixture(std::any::type_name_of_val(&here), "unavailable", Idiom::Pad)
    else {
        return;
    };
    step(app.wait_for("id:sports-empty >> text:Sports fixtures are unavailable"));
    let action = "id:sports-screen >> role:button[Add a playlist]";
    let label = "id:sports-screen >> role:button[Add a playlist] >> text:Add a playlist";
    step(app.wait_for(action));

    let screen = app.screen();
    let viewport = screen.layout("id:sports-screen").unwrap().unwrap().bounds;
    for selector in [action, label] {
        let layout = screen.layout(selector).unwrap().unwrap();
        assert!(
            !layout.hidden
                && !layout.clipped
                && layout.bounds.intersect(&viewport) == layout.bounds,
            "{selector} bounds {:?} must fit inside the Sports viewport {viewport:?}",
            layout.bounds,
        );
    }
    let target = screen.layout(action).unwrap().unwrap().bounds.size;
    assert!(
        target.width >= px(48.0) && target.height >= px(48.0),
        "{target:?}"
    );
    let preview = screen.layout("id:sports-preview").unwrap().unwrap().bounds;
    assert!(
        preview.size.width < viewport.size.width * 0.5,
        "{preview:?}"
    );
}

#[test]
fn empty_favorites_has_one_action_that_opens_sports_search() {
    fn here() {}
    let Some((_home, mut app)) =
        explore_layout_fixture(std::any::type_name_of_val(&here), "1", Idiom::Tv)
    else {
        return;
    };
    wait_text(&mut app, "sports-focused-event", "Northport – Lake City");
    step(app.press("id:sports-groups >> role:tab[Favorites]"));
    let find = "id:sports-screen >> role:button[Find a team or league]";
    let screen = app.screen();
    assert!(
        screen.matches(find).unwrap(),
        "empty Favorites should offer {find}"
    );
    for other in [
        "Update fixtures",
        "Now",
        "Search",
        "Show scores",
        "Settings",
        "Add a playlist",
    ] {
        assert!(
            !screen
                .matches(&format!("id:sports-screen >> role:button[{other}]"))
                .unwrap(),
            "empty Favorites still offers {other}",
        );
    }

    step(app.press_key("up"));
    assert!(app.screen().accessibility_state(find).unwrap().selected);
    step(app.press_key("enter"));
    step(app.wait_for("id:search-field"));
    step(app.type_text("id:search-field", "Northport"));
    step(app.run_for(Duration::from_millis(200)));
    step(app.press("id:search-screen >> role:button[Northport – Lake City]"));
    step(app.wait_for("id:menu-panel >> role:menuitem[Add to Favorites]"));
}

#[test]
fn empty_favorites_shows_coverage_only_after_a_follow() {
    fn here() {}
    let Some((_home, mut app)) =
        explore_layout_fixture(std::any::type_name_of_val(&here), "unavailable", Idiom::Tv)
    else {
        return;
    };
    let warning = "id:sports-screen >> text:/^(Sports fixtures are unavailable|Fixture coverage is incomplete or out of date)$/";
    let favorites = "id:sports-groups >> role:tab[Favorites]";
    step(app.wait_for(warning));
    step(app.press(favorites));
    step(app.wait_for("id:sports-empty >> text:No favorites yet"));
    assert!(
        !app.screen().matches(warning).unwrap(),
        "a profile with no follows should see no coverage warning",
    );

    step(app.long_press("id:sports-groups >> role:tab[NBA]"));
    step(app.press("id:menu-panel >> role:menuitem[Add NBA to Favorites]"));
    step(app.wait_for("id:menu-panel >> role:menuitem[Remove NBA from Favorites]"));
    step(app.press_key("escape"));
    step(app.wait_for_gone("id:menu-title", Duration::from_secs(3)));
    step(app.press(favorites));
    step(app.wait_until(
        "coverage warning in Favorites",
        Duration::from_secs(5),
        |screen| {
            screen
                .accessibility_state(favorites)
                .is_ok_and(|tab| tab.selected)
                && screen.matches(warning).unwrap()
        },
    ));
}

#[test]
fn long_matchups_fit_the_timeline_and_search_at_large_text() {
    fn here() {}
    let Some(_home) = crate::isolated::run_with_env(std::any::type_name_of_val(&here), MATCHUP_ENV)
    else {
        return;
    };
    let mut app = open_matchup_fixture(Idiom::Tv, 880.0, 620.0);
    let compact = |text: &str| {
        (text.contains("Mountaineers")
            && text.contains("Thunderbirds")
            && !text.contains("Southwestern")
            && !text.contains("Northern"))
            || (text.contains("SCVM") && text.contains("NCMT"))
    };
    step(app.wait_until(
        "two short names in each visible copy of the timeline cell",
        Duration::from_secs(5),
        |screen| {
            screen
                .layout_nodes()
                .iter()
                .filter(|node| {
                    !node.hidden
                        && node.test_id.as_deref() == Some("sports-game-title")
                        && node.text.as_ref().is_some_and(|title| {
                            title.text.max_lines == 2
                                && title.text.text == "Mountaineers\nThunderbirds"
                        })
                })
                .count()
                >= 2
        },
    ));
    step(app.set_viewport(Size::new(px(650.0), px(620.0))));
    step(app.wait_until(
        "a short unfocused name and a full focused name",
        Duration::from_secs(5),
        |screen| {
            let shortened = ["Mountaineers", "Thunderbirds"]
                .iter()
                .any(|name| has_text(screen, "sports-team-name", name));
            shortened
                && screen.layout_nodes().iter().any(|node| {
                    node.test_id.as_deref() == Some("sports-team-name")
                        && node.text.as_ref().is_some_and(|text| {
                            text.text.max_lines == 0 && text.text.text.chars().count() > 25
                        })
                })
        },
    ));

    step(app.set_viewport(Size::new(px(500.0), px(1000.0))));
    step(app.set_environment("portrait tablet", |env| env.idiom = Idiom::Pad));
    step(app.press("id:sports-screen >> role:button[Search]"));
    step(app.wait_for("id:search-field"));
    step(app.type_text("id:search-field", "Copper Valley"));
    step(app.run_for(Duration::from_millis(200)));
    step(app.wait_until(
        "both opponents in the Sports result title",
        Duration::from_secs(5),
        |screen| {
            let nodes = screen.layout_nodes();
            nodes
                .iter()
                .filter(|node| node.test_id.as_deref() == Some("search-result"))
                .any(|row| {
                    nodes
                        .iter()
                        .filter(|node| node.parent == row.id)
                        .any(|column| {
                            nodes.iter().any(|node| {
                                node.parent == column.id
                                    && node.text.as_ref().is_some_and(|title| {
                                        title.text.max_lines == 2 && compact(&title.text.text)
                                    })
                            })
                        })
                })
        },
    ));
}

const MATCHUP_ENV: &[(&str, &str)] = &[
    ("PATINA_SPORTS_HUB", "1"),
    ("PATINA_TEST_SPORTS_FIXTURES", "matchup-fit"),
];

fn open_matchup_fixture(idiom: Idiom, width: f32, height: f32) -> Headless {
    let mut config = EngineConfig {
        viewport: Size::new(px(width), px(height)),
        ..EngineConfig::new(nsh_core::element::Root::of::<iptv_app::App>())
    };
    config.environment.idiom = idiom;
    config.environment.os = Os::Android;
    config.environment.font_scale = 1.3;
    let mut app = Headless::start_controlled(config).unwrap();
    step(app.press("id:wizard-welcome-sports"));
    app
}

#[test]
fn game_panel_fits_both_long_team_names_at_large_text() {
    fn here() {}
    let Some(_home) = crate::isolated::run_with_env(std::any::type_name_of_val(&here), MATCHUP_ENV)
    else {
        return;
    };
    let mut app = open_matchup_fixture(Idiom::Tv, 960.0, 540.0);
    step(app.long_press(
        "id:sports-timeline >> role:cell[/^Southwestern Copper Valley Mountaineers/] >> nth=0",
    ));
    step(app.wait_until(
        "both short names in the game panel title",
        Duration::from_secs(5),
        |screen| {
            screen.layout_nodes().iter().any(|node| {
                !node.hidden
                    && node.test_id.as_deref() == Some("menu-title")
                    && node.text.as_ref().is_some_and(|label| {
                        matches!(
                            label.text.text.as_str(),
                            "Mountaineers – Thunderbirds" | "Mountaineers\nThunderbirds"
                        ) && label.text.max_lines == 2
                            && label.text.ellipsize == nsh_core::EllipsizeMode::Clip
                    })
            })
        },
    ));
}

#[test]
fn the_postponed_timeline_cell_keeps_its_matchup_and_status() {
    fn here() {}
    let Some(_home) = crate::isolated::run_with_env(std::any::type_name_of_val(&here), MATCHUP_ENV)
    else {
        return;
    };
    let mut app = open_matchup_fixture(Idiom::Tv, 1280.0, 720.0);
    step(app.press("id:sports-groups >> role:tab[Premier League]"));
    step(app.wait_until(
        "postponed status inside its matchup cell",
        Duration::from_secs(5),
        |screen| {
            let nodes = screen.layout_nodes();
            nodes
                .iter()
                .filter(|cell| !cell.hidden && cell.test_id.as_deref() == Some("sports-game"))
                .any(|cell| {
                    nodes.iter().any(|status| {
                        status.parent == cell.id
                            && status.test_id.as_deref() == Some("sports-game-status")
                            && status
                                .text
                                .as_ref()
                                .is_some_and(|text| text.text.text == "Postponed")
                            && status.bounds.origin.y + status.bounds.size.height
                                <= cell.bounds.origin.y + cell.bounds.size.height
                    }) && nodes.iter().any(|title| {
                        title.parent == cell.id
                            && title.test_id.as_deref() == Some("sports-game-title")
                            && title.text.as_ref().is_some_and(|text| {
                                text.text.text.contains("Waterside")
                                    && text.text.text.contains("West Halden")
                            })
                    })
                })
        },
    ));
}

#[test]
fn both_premier_league_badges_fit_at_large_tablet_text() {
    use nsh_core::{ApproxTextEngine, TextEngine};

    fn here() {}
    let Some(_home) = crate::isolated::run_with_env(std::any::type_name_of_val(&here), MATCHUP_ENV)
    else {
        return;
    };
    let mut app = open_matchup_fixture(Idiom::Pad, 500.0, 1000.0);
    step(app.press("id:sports-agenda-groups >> role:tab[Premier League]"));
    step(app.wait_for("id:sports-agenda-events >> role:button[/Waterside/]"));
    step(app.wait_until(
        "both measured codes in the tablet matchup",
        Duration::from_secs(5),
        |screen| {
            let nodes = screen.layout_nodes();
            let font = ApproxTextEngine;
            let badge = |code: &str| {
                let node = nodes.iter().find(|node| {
                    !node.hidden
                        && node.test_id.as_deref() == Some("sports-team-initials")
                        && node.text.as_ref().is_some_and(|text| {
                            text.text.text == code && text.content.size.width > px(0.0)
                        })
                })?;
                let well = nodes.iter().find(|well| well.id == node.parent)?;
                let pair = nodes.iter().find(|pair| pair.id == well.parent)?;
                let card = nodes.iter().find(|card| card.id == pair.parent)?;
                let text = node.text.as_ref()?;
                let natural = font.measure(&font.prepare(&text.text), None);
                (card.test_id.as_deref() == Some("sports-agenda-event")
                    && text.content.is_contained_within(&well.bounds)
                    && natural.width <= text.content.size.width)
                    .then_some(well)
            };
            badge("WAT")
                .zip(badge("WHAL"))
                .is_some_and(|(first, second)| {
                    first.bounds.origin.x + first.bounds.size.width <= second.bounds.origin.x
                        && first.parent == second.parent
                })
        },
    ));
}

#[test]
fn fixture_search_opens_the_same_game_and_restores_its_result() {
    fn here() {}
    let Some(_home) = crate::isolated::run_with_env(
        std::any::type_name_of_val(&here),
        &[
            ("PATINA_SPORTS_HUB", "1"),
            ("PATINA_TEST_SPORTS_FIXTURES", "1"),
        ],
    ) else {
        return;
    };
    let mut config = EngineConfig {
        viewport: Size::new(px(1280.0), px(720.0)),
        ..EngineConfig::new(nsh_core::element::Root::of::<iptv_app::App>())
    };
    config.environment.idiom = Idiom::Desktop;
    config.environment.os = Os::Linux;
    let mut app = Headless::start_controlled(config).unwrap();
    step(app.press("id:wizard-welcome-sports"));
    // The live game can have started yesterday, so Today may focus another league.
    step(app.wait_for("id:sports-timeline >> role:cell[/Northport – Lake City/]"));
    let nfl = "id:sports-groups >> role:tab[NFL]";
    step(app.press(nfl));
    step(
        app.wait_until("NFL selected", Duration::from_secs(3), |screen| {
            screen.selected(nfl).unwrap_or(false)
        }),
    );
    wait_text(&mut app, "sports-focused-event", "Ridgefield – High Plains");
    step(app.wait_for("id:sports-timeline >> role:cell[/Ridgefield – High Plains/]"));
    step(app.press("id:sports-groups >> role:tab[College football]"));
    wait_text(&mut app, "sports-focused-event", "Copper State – Pine Tech");
    step(app.wait_for("id:sports-timeline >> role:cell[/Copper State – Pine Tech/]"));
    step(app.press("id:sports-groups >> role:tab[NBA]"));
    wait_text(&mut app, "sports-focused-event", "Northport – Lake City");

    step(app.press("id:sports-screen >> role:button[Search]"));
    step(app.wait_for("id:search-field"));
    step(app.type_text("id:search-field", "Northport"));
    step(app.run_for(Duration::from_millis(200)));
    let result = "id:search-screen >> role:button[Northport – Lake City]";
    step(app.wait_for(result));
    assert!(!app.screen().matches("role:tab[/Programs/]").unwrap());
    assert!(!app.screen().matches("text:/29–24/").unwrap());
    let nodes = app.screen().layout_nodes();
    let (title, column_id) = nodes
        .iter()
        .filter(|node| node.test_id.as_deref() == Some("search-result"))
        .flat_map(|row| nodes.iter().filter(move |node| node.parent == row.id))
        .find_map(|column| {
            nodes.iter().find_map(|node| {
                (node.parent == column.id
                    && node.text.as_ref().is_some_and(|text| {
                        text.text.text == "Northport – Lake City" && text.text.max_lines == 2
                    }))
                .then_some((node, column.id))
            })
        })
        .expect("Sports result title can wrap");
    assert!(nodes.iter().any(|node| {
        node.parent == column_id
            && node
                .text
                .as_ref()
                .is_some_and(|text| text.text.text.starts_with("Not on your channels · NBA"))
            && node.bounds.origin.y > title.bounds.origin.y
    }));
    step(app.press(result));
    wait_text(&mut app, "menu-title", "Northport – Lake City");

    step(app.press_key("escape"));
    step(app.wait_for_gone("id:menu-title", Duration::from_secs(3)));
    step(app.wait_for(result));
    assert!(app.screen().accessibility_state(result).unwrap().selected);

    step(app.set_viewport(Size::new(px(680.0), px(1000.0))));
    step(app.set_environment("tablet keyboard", |env| {
        env.idiom = Idiom::Pad;
        env.os = Os::Android;
        env.font_scale = 1.3;
        env.keyboard_height = px(430.0);
    }));
    step(app.wait_until(
        "Sports results above the keyboard",
        Duration::from_secs(3),
        |screen| {
            let nodes = screen.layout_nodes();
            ["search-screen", "search-result"].iter().all(|id| {
                nodes.iter().any(|node| {
                    !node.hidden
                        && node.test_id.as_deref() == Some(*id)
                        && node.bounds.origin.y + node.bounds.size.height <= px(570.0)
                })
            })
        },
    ));
    assert!(app.screen().accessibility_state(result).unwrap().selected);
    step(app.set_environment("keyboard hidden", |env| env.keyboard_height = px(0.0)));
    step(app.press("id:search-screen >> role:button[Close]"));
    step(app.wait_for_gone("id:search-screen", Duration::from_secs(3)));
    let game = "id:sports-agenda-events >> role:button[Northport – Lake City]";
    step(app.wait_for(game));
    assert!(app.screen().accessibility_state(game).unwrap().selected);
    step(app.press("id:sports-corner-back"));
    step(app.wait_for_gone("id:sports-screen", Duration::from_secs(3)));
    step(app.wait_for("id:wizard-welcome-add"));
}

/// A game's panel opened over a search from the hub: closed by Escape and
/// by its own Back button it returns to the search and, when the search is
/// closed, to the hub it was opened from. Each time it opens again.
#[test]
fn a_games_panel_over_a_search_closes_and_reopens_by_escape_and_by_its_back_button() {
    fn here() {}
    let Some(_home) = crate::isolated::run_with_env(
        std::any::type_name_of_val(&here),
        &[
            ("PATINA_SPORTS_HUB", "1"),
            ("PATINA_TEST_SPORTS_FIXTURES", "1"),
        ],
    ) else {
        return;
    };
    let mut config = EngineConfig {
        viewport: Size::new(px(1280.0), px(720.0)),
        ..EngineConfig::new(nsh_core::element::Root::of::<iptv_app::App>())
    };
    config.environment.idiom = Idiom::Desktop;
    config.environment.os = Os::Linux;
    let mut app = Headless::start_controlled(config).unwrap();
    step(app.press("id:wizard-welcome-sports"));
    step(app.wait_for("id:sports-timeline >> role:cell[/Northport – Lake City/]"));
    step(app.press("id:sports-groups >> role:tab[NBA]"));
    wait_text(&mut app, "sports-focused-event", "Northport – Lake City");

    step(app.press("id:sports-screen >> role:button[Search]"));
    step(app.wait_for("id:search-field"));
    step(app.type_text("id:search-field", "Northport"));
    // The query's debounce is app time.
    step(app.run_for(Duration::from_millis(200)));
    let result = "id:search-screen >> role:button[Northport – Lake City]";
    step(app.wait_for(result));
    let panel = "id:menu-title";
    let back = "id:menu-panel >> role:button[Back]";

    for leave in ["escape", "back button", "escape again"] {
        step(app.press(result));
        wait_text(&mut app, "menu-title", "Northport – Lake City");
        if leave == "back button" {
            step(app.press(back));
        } else {
            step(app.press_key("escape"));
        }
        step(app.wait_for_gone(panel, Duration::from_secs(3)));
        step(app.wait_for(result));
        assert!(
            app.screen().accessibility_state(result).unwrap().selected,
            "after {leave}: the search is where it was"
        );
    }

    step(app.press("id:search-screen >> role:button[Close]"));
    step(app.wait_for_gone("id:search-screen", Duration::from_secs(3)));
    wait_text(&mut app, "sports-focused-event", "Northport – Lake City");
    assert!(
        !app.screen().matches(panel).unwrap(),
        "no panel is left open"
    );
}

#[test]
fn sports_master_setting_defaults_off_and_updates_the_live_rail() {
    fn here() {}
    let Some(home) = crate::isolated::run_with_env(
        std::any::type_name_of_val(&here),
        &[
            ("PATINA_SPORTS_HUB", "0"),
            ("PATINA_TEST_SPORTS_FIXTURES", "1"),
        ],
    ) else {
        return;
    };
    let path = home.data_dir().join("settings.json");
    let mut settings = Settings::new();
    // Environment 0 leaves a Sports-enabled build's default on.
    if cfg!(feature = "sports-hub") {
        settings
            .set(SPORTS_ENABLED.as_str(), Value::Bool(false))
            .unwrap();
    }
    for key in ["general.resume_last_channel", "guide.autoplay"] {
        settings.set(key, Value::Bool(false)).unwrap();
    }
    let playlist = "#EXTM3U\n#EXTINF:-1,Local A\nhttp://127.0.0.1:1/generated.ts\n";
    let mut fixture = crate::personalization::start_with_playlist(home, settings, playlist);
    let app = &mut fixture.app;
    const TAB: &str = "id:navigation-rail >> role:tab[Sports hub]";
    const SETTINGS: &str = "id:navigation-rail >> role:tab[Settings]";
    const SWITCH: &str = "id:settings-content >> role:switch[/^Sports Hub/]";
    const FIXTURES: &str = "id:settings-content >> role:switch[/^ESPN schedules and scores/]";
    const CLOSE: &str = "id:settings-content >> role:button[Close]";
    const WAIT: Duration = Duration::from_secs(5);

    let open_setting = |app: &mut Headless| {
        open_rail_item(app, "Settings");
        step(app.press("id:settings-content >> role:tab[Sports]"));
        step(app.wait_for(SWITCH));
    };
    let toggle = |app: &mut Headless, switch: &str, key: &str, enabled| {
        step(app.press(switch));
        let expected = if enabled {
            Checked::True
        } else {
            Checked::False
        };
        step(
            app.wait_until("Sports settings toggle state", WAIT, |screen| {
                screen
                    .accessibility_state(switch)
                    .is_ok_and(|state| state.checked == Some(expected))
            }),
        );
        step(app.wait_outside("saved Sports setting", WAIT, || {
            std::fs::read_to_string(&path).ok().is_some_and(|json| {
                Settings::from_json(&json).is_ok_and(|(settings, _)| {
                    settings.stored(key, &Target::Global) == Some(&Value::Bool(enabled))
                })
            })
        }));
        step(app.press(CLOSE));
        step(app.wait_for_gone("id:settings-screen", WAIT));
    };
    let open_rail = |app: &mut Headless| {
        if !app.screen().matches(SETTINGS).unwrap() {
            step(app.open_guide_groups());
        }
        step(app.wait_for(SETTINGS));
    };

    open_rail(app);
    assert!(!app.screen().matches(TAB).unwrap());
    open_setting(app);
    assert_eq!(
        app.screen().accessibility_state(SWITCH).unwrap().checked,
        Some(Checked::False)
    );

    toggle(app, SWITCH, SPORTS_ENABLED.as_str(), true);
    open_rail(app);
    step(app.press(TAB));
    step(app.wait_for("id:sports-screen >> text:Northport – Lake City"));
    step(app.wait_for("id:sports-screen >> text:Not on your channels"));
    assert!(
        !app.screen()
            .matches("id:sports-screen >> role:button[/^(Enable|Disable) fixture data$/]")
            .unwrap()
    );
    assert!(!app.screen().matches("id:sports-fixture-consent").unwrap());

    step(app.press("id:sports-corner-back"));
    step(app.wait_for_gone("id:sports-screen", WAIT));
    open_setting(app);
    toggle(
        app,
        FIXTURES,
        iptv_settings::keys::SPORTS_ESPN_FIXTURES.as_str(),
        false,
    );
    open_rail(app);
    step(app.press(TAB));
    step(app.wait_for("id:sports-empty >> text:/^(No sports airings listed on your channels|Sports guide coverage is unavailable)$/"));
    assert!(
        !app.screen()
            .matches("id:sports-screen >> text:Northport – Lake City")
            .unwrap()
    );

    step(app.press("id:sports-corner-back"));
    step(app.wait_for_gone("id:sports-screen", WAIT));
    open_setting(app);
    toggle(app, SWITCH, SPORTS_ENABLED.as_str(), false);
    open_rail(app);
    step(app.wait_for_gone(TAB, WAIT));
}

#[test]
fn today_and_league_agenda_explain_a_postponed_kickoff() {
    fn here() {}
    let Some(_home) = crate::isolated::run_with_env(
        std::any::type_name_of_val(&here),
        &[
            ("PATINA_SPORTS_HUB", "1"),
            ("PATINA_TEST_SPORTS_FIXTURES", "postponed"),
            ("IPTV_TEST_DEVICE_SIGNALS", "1"),
            ("IPTV_TEST_PLATFORM", "android"),
        ],
    ) else {
        return;
    };
    let config = EngineConfig {
        viewport: Size::new(px(760.0), px(980.0)),
        ..EngineConfig::new(nsh_core::element::Root::of::<iptv_app::App>())
    };
    let mut app = Headless::start_controlled(config).unwrap();
    step(app.wait_for("id:wizard-welcome-add"));
    crate::device_signals::report(&mut app, "tablet", true, false);
    step(app.press("id:wizard-welcome-sports"));

    let agenda = "id:sports-agenda-events";
    let postponed =
        format!(r"{agenda} >> text:/^Postponed · New date pending\s+Originally .+ · .+/");
    let row = format!("{agenda} >> role:button[Northport – Lake City]");
    step(app.wait_for(&row));
    for league in [false, true] {
        if league {
            let nba = "id:sports-agenda-groups >> role:tab[NBA]";
            step(app.press(nba));
            step(
                app.wait_until("NBA tab selected", Duration::from_secs(3), |screen| {
                    screen
                        .accessibility_state(nba)
                        .is_ok_and(|tab| tab.selected)
                }),
            );
        }
        assert!(
            app.screen().matches(&postponed).unwrap(),
            "postponed row needs its original date and time, league tab: {league}"
        );
        assert!(
            !app.screen()
                .matches(&format!("{row} >> text:Not on your channels"))
                .unwrap(),
            "postponed row must omit availability, league tab: {league}",
        );
    }
}
