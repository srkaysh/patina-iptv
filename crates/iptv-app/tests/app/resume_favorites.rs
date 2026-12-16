//! Play the last channel on start (`general.resume_last_channel`) with that
//! channel among the playlist's favorites: the guide behind full screen
//! shows Favorites, so Back lands there with the channel focused. Not a
//! favorite of this playlist, or no Favorites category offered
//! (`channels.show_favorites`): All channels, as before. One stream opens.
//! The list is decided once: the viewer's later choices and favorite
//! edits are left alone, a hidden channel focuses nothing in its place,
//! and a PIN-locked channel moves the guide only once its PIN admits it.
//! A guide asked to open on Favorites (`channels.playlist_opens`) still
//! returns a resumed channel Favorites lacks to All channels.
use crate::AppHeadlessExt;
use crate::headless::Headless;
use crate::isolated::Home;
use iptv_core::organization::GroupPreference;
use iptv_providers::{
    SecretUrl,
    model::{M3uSourceConfig, Source, SourceConfig},
};
use iptv_settings::{Settings, Value};
use iptv_store_sqlite::{SourceId, SourcePolicy, Store};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const M3U: &str = "#EXTM3U\n\
                   #EXTINF:-1 group-title=\"News\",Local A\n\
                   http://example.test/a\n\
                   #EXTINF:-1 group-title=\"News\",Local B\n\
                   http://example.test/b\n\
                   #EXTINF:-1 group-title=\"Sport\",Local C\n\
                   http://example.test/c\n";

const BANNER: &str = "id:player-banner >> text:/Local C( · Synthetic resume)?$/";

#[track_caller]
fn step(result: Result<(), String>) {
    if let Err(error) = result {
        panic!("{error}");
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Favorite {
    /// The resumed channel is a favorite of the shown playlist.
    Here,
    /// The resumed channel is a favorite only of another playlist with the same key
    /// (both playlists show merged, as All playlists).
    Elsewhere,
    /// The resumed channel is a favorite of this playlist, beside another one.
    HereBeside,
    /// Only Local A is a favorite.
    Not,
}

/// The stored state before the cold start.
#[derive(Clone, Copy)]
struct Setup {
    favorite: Favorite,
    offer_favorites: bool,
    offer_all: bool,
    resume_news: bool,
    sport_favorites_only: bool,
    /// The resumed channel is hidden in its playlist.
    hidden: bool,
    /// The resumed channel is protected by the parental PIN 2468.
    locked: bool,
    /// The viewer blocked the resumed channel in the guide's organization.
    blocked: bool,
    /// **The guide opens on** Favorites (`channels.playlist_opens`).
    opens_on_favorites: bool,
}

impl Setup {
    fn new(favorite: Favorite) -> Self {
        Setup {
            favorite,
            offer_favorites: true,
            offer_all: true,
            resume_news: false,
            sport_favorites_only: false,
            hidden: false,
            locked: false,
            blocked: false,
            opens_on_favorites: false,
        }
    }
}

fn add_playlist(store: &mut Store, home: &Home, name: &str, m3u: &str) -> SourceId {
    let playlist = home.path().join(format!("{name}.m3u"));
    std::fs::write(&playlist, m3u).unwrap();
    let source = store
        .add_source(&Source {
            name: name.into(),
            config: SourceConfig::M3u(M3uSourceConfig {
                location: SecretUrl::new(playlist.to_string_lossy()),
                user_agent: None,
                referrer: None,
                origin: None,
            }),
        })
        .unwrap();
    let m = iptv_providers::m3u::parse_m3u(m3u);
    store
        .replace_catalog(source, &m.groups, &m.channels.items, &[], &[])
        .unwrap();
    store
        .set_source_policy(
            source,
            SourcePolicy {
                refresh_on_start: false,
                ..Default::default()
            },
        )
        .unwrap();
    source
}

/// Seeds a legacy channel key, then starts the app.
fn launch(home: &Home, setup: Setup) -> Headless {
    launch_playlist(home, setup, M3U)
}

fn launch_playlist(home: &Home, setup: Setup, m3u: &str) -> Headless {
    let dir = crate::isolated::data_dir(home.path());
    std::fs::create_dir_all(&dir).unwrap();
    let mut settings = Settings::new();
    for (key, value) in [
        ("general.resume_last_channel", true),
        ("guide.autoplay", false),
        ("channels.show_favorites", setup.offer_favorites),
        ("channels.show_all_channels", setup.offer_all),
        ("parental.live_enabled", setup.locked),
    ] {
        settings.set(key, Value::Bool(value)).unwrap();
    }
    if setup.opens_on_favorites {
        settings
            .set("channels.playlist_opens", Value::choice("favorites"))
            .unwrap();
    }
    std::fs::write(dir.join("settings.json"), settings.to_json_string()).unwrap();
    let mut store = crate::isolated::open_database(dir.join("iptv.sqlite")).unwrap();
    let source = add_playlist(&mut store, home, "Synthetic resume", m3u);
    let m = iptv_providers::m3u::parse_m3u(m3u);
    let [a, b, c] = [0, 1, 2].map(|i| &m.channels.items[i].id);
    let last = if setup.resume_news { b } else { c };
    store.set_favorite(source, a, true).unwrap();
    if setup.sport_favorites_only {
        let sport = m.groups.iter().find(|group| group.name == "Sport").unwrap();
        store
            .set_guide_group_preference(
                source,
                sport.id.as_str(),
                GroupPreference::FavoritesOnly(true),
            )
            .unwrap();
        // This row appears only when the startup refresh replaces the cache.
        store
            .set_source_policy(source, SourcePolicy::default())
            .unwrap();
        std::fs::write(
            home.path().join("Synthetic resume.m3u"),
            format!("{m3u}#EXTINF:-1,Refreshed channel\nhttp://example.test/refresh\n"),
        )
        .unwrap();
    }
    match setup.favorite {
        Favorite::Here => store.set_favorite(source, last, true).unwrap(),
        Favorite::Elsewhere => {
            let other = add_playlist(&mut store, home, "Synthetic other", M3U);
            store.set_favorite(other, last, true).unwrap();
        }
        Favorite::HereBeside => {
            store.set_favorite(source, last, true).unwrap();
            add_playlist(&mut store, home, "Synthetic other", M3U);
        }
        Favorite::Not => {}
    }
    if setup.hidden {
        store.set_hidden(source, last, true).unwrap();
    }
    if setup.blocked {
        store.set_blocked(source, last, true).unwrap();
    }
    if setup.locked {
        set_pin(&mut store);
        store
            .set_parental_blocked(
                &iptv_core::parental::Target::live(source.0, last.as_str()),
                true,
            )
            .unwrap();
    }
    store.set_active_source(source).unwrap();
    drop(store);
    std::fs::write(
        dir.join(format!("last_channel-{}", source.0)),
        last.as_str(),
    )
    .unwrap();
    crate::cov_data::start()
}

/// Waits for the resumed channel full screen, its one stream opened.
fn playing(app: &mut Headless, before: u64) {
    step(app.wait_for_within(BANNER, Duration::from_secs(20)));
    step(
        app.wait_outside("the resumed stream opens", Duration::from_secs(5), || {
            iptv_app::player_has_source(0) && iptv_app::player_opens(0) > before
        }),
    );
}

/// The banner hides on its own; Back then shows the guide.
fn to_guide(app: &mut Headless) {
    step(app.run_for(Duration::from_secs(10)));
    step(app.press_key("backspace"));
}

/// Launches, waits for the resumed channel, and goes back to the guide.
fn resume(home: &Home, setup: Setup) -> Headless {
    let before = iptv_app::player_opens(0);
    let mut app = launch(home, setup);
    playing(&mut app, before);
    to_guide(&mut app);
    assert_eq!(iptv_app::player_opens(0), before + 1, "one stream opens");
    app
}

fn channel_selected(app: &Headless, name: &str) -> bool {
    app.screen()
        .accessibility_state(&format!("id:guide-ui >> label:{name}"))
        .is_ok_and(|s| s.selected)
}

#[track_caller]
fn lands_in(app: &mut Headless, list: &str, channel: &str) {
    step(app.wait_for(&format!("role:grid[{list}]")));
    assert!(channel_selected(app, channel), "{:?}", app.screen().texts());
}

/// Toggles the playing channel's favorite from the full-screen menu
/// strip, then hides it.
fn toggle_favorite(app: &mut Headless) {
    step(app.press_key("m"));
    step(app.wait_for("text:/M or Esc hide/"));
    step(app.press("text:☆ Favorite"));
    step(app.wait_for("text:★ Favorite"));
    step(app.press_key("escape"));
}

#[test]
fn a_resumed_favorite_returns_to_favorites() {
    let Some(home) = isolated!() else { return };
    let mut app = resume(&home, Setup::new(Favorite::Here));
    lands_in(&mut app, "Favorites", "Local C");
    // Favorites lists A and C only.
    assert!(
        !app.screen()
            .matches("id:guide-ui >> label:Local B")
            .unwrap()
    );
}

#[test]
fn a_resumed_channel_that_is_not_a_favorite_returns_to_all_channels() {
    let Some(home) = isolated!() else { return };
    let mut app = resume(&home, Setup::new(Favorite::Not));
    lands_in(&mut app, "All channels", "Local C");
}

#[test]
fn another_playlists_favorite_returns_to_all_channels() {
    let Some(home) = isolated!() else { return };
    let mut app = resume(&home, Setup::new(Favorite::Elsewhere));
    // The merged list's focus stays where it was, as before.
    step(app.wait_for("role:grid[All playlists]"));
}

/// The guide asked to open on Favorites (#773) still returns a resumed
/// channel that Favorites lacks to All channels.
#[test]
fn a_resumed_channel_that_is_not_a_favorite_returns_to_all_channels_over_favorites_first() {
    let Some(home) = isolated!() else { return };
    let mut app = resume(
        &home,
        Setup {
            opens_on_favorites: true,
            ..Setup::new(Favorite::Not)
        },
    );
    lands_in(&mut app, "All channels", "Local C");
}

/// Entering the PIN of a locked resumed channel picks no row: the guide
/// still returns it to All channels over Favorites first.
#[test]
fn a_locked_channel_that_is_not_a_favorite_returns_to_all_channels_over_favorites_first() {
    let Some(home) = isolated!() else { return };
    let before = iptv_app::player_opens(0);
    let mut app = launch(
        &home,
        Setup {
            locked: true,
            opens_on_favorites: true,
            ..Setup::new(Favorite::Not)
        },
    );
    unlock(&mut app);
    playing(&mut app, before);
    to_guide(&mut app);
    assert_eq!(iptv_app::player_opens(0), before + 1, "one stream opens");
    lands_in(&mut app, "All channels", "Local C");
}

/// Without an All channels category, the resumed channel's own group.
#[test]
fn without_all_channels_a_resumed_channel_returns_to_its_group_over_favorites_first() {
    let Some(home) = isolated!() else { return };
    let mut app = resume(
        &home,
        Setup {
            offer_all: false,
            opens_on_favorites: true,
            ..Setup::new(Favorite::Not)
        },
    );
    lands_in(&mut app, "Sport", "Local C");
}

#[test]
fn without_all_channels_a_resumed_ungrouped_channel_still_has_a_row() {
    let Some(home) = isolated!() else { return };
    let (url, server) = crate::recordings::local_capture();
    let playlist = M3U
        .replace(" group-title=\"Sport\",Local C", ",Local C")
        .replace("http://example.test/c", &url);
    let before = iptv_app::player_opens(0);
    let mut app = launch_playlist(
        &home,
        Setup {
            offer_all: false,
            opens_on_favorites: true,
            ..Setup::new(Favorite::Not)
        },
        &playlist,
    );
    playing(&mut app, before);
    to_guide(&mut app);
    lands_in(&mut app, "All channels", "Local C");
    step(app.open_guide_groups());
    step(app.wait_for("id:guide-groups >> role:tab[Favorites]"));
    assert!(
        !app.screen()
            .matches("id:guide-groups >> role:tab[All channels]")
            .unwrap()
    );
    drop(app);
    server.join().unwrap();
}

#[test]
fn without_all_channels_a_resumed_channel_skips_a_group_that_filters_it_out() {
    let Some(home) = isolated!() else { return };
    let (url, server) = crate::recordings::local_capture();
    let playlist = M3U.replace("http://example.test/c", &url);
    let window = iptv_runtime::boundary_delay::hold_next("stored_opening", "guide_window");
    let before = iptv_app::player_opens(0);
    let mut app = launch_playlist(
        &home,
        Setup {
            offer_all: false,
            opens_on_favorites: true,
            sport_favorites_only: true,
            ..Setup::new(Favorite::Not)
        },
        &playlist,
    );
    playing(&mut app, before);
    step(
        app.wait_outside("the cached guide is shown", Duration::from_secs(20), || {
            window.is_entered()
        }),
    );
    to_guide(&mut app);
    lands_in(&mut app, "All channels", "Local C");
    window.release();
    step(app.wait_for_import("role:grid[All channels] >> id:guide-row >> text:Refreshed channel"));
    assert!(
        channel_selected(&app, "Local C"),
        "{:?}",
        app.screen().texts()
    );
    drop(app);
    server.join().unwrap();
}

#[test]
fn another_playlists_favorite_returns_to_all_playlists_over_favorites_first() {
    let Some(home) = isolated!() else { return };
    let mut app = resume(
        &home,
        Setup {
            opens_on_favorites: true,
            ..Setup::new(Favorite::Elsewhere)
        },
    );
    step(app.wait_for("role:grid[All playlists]"));
}

/// The combined guide always offers All playlists, whatever the All
/// channels switch says: a resumed channel Favorites lacks goes back there.
#[test]
fn hiding_all_channels_keeps_all_playlists_for_a_resumed_channel_over_favorites_first() {
    let Some(home) = isolated!() else { return };
    let mut app = resume(
        &home,
        Setup {
            offer_all: false,
            opens_on_favorites: true,
            ..Setup::new(Favorite::Elsewhere)
        },
    );
    // As with All channels shown (above): the list, not the row.
    step(app.wait_for("role:grid[All playlists]"));
}

#[test]
fn a_resumed_favorite_beside_another_playlist_returns_to_favorites() {
    let Some(home) = isolated!() else { return };
    let mut app = resume(&home, Setup::new(Favorite::HereBeside));
    lands_in(&mut app, "Favorites", "Local C");
    step(app.wait_for("id:guide-header-details >> text:Synthetic resume · Sport"));
    assert_eq!(app.screen().count("id:guide-channel-name").unwrap(), 2);
}

#[test]
fn without_a_favorites_category_a_resumed_favorite_returns_to_all_channels() {
    let Some(home) = isolated!() else { return };
    let mut app = resume(
        &home,
        Setup {
            offer_favorites: false,
            ..Setup::new(Favorite::Here)
        },
    );
    lands_in(&mut app, "All channels", "Local C");
}

#[test]
fn favoriting_the_resumed_channel_keeps_its_list() {
    let Some(home) = isolated!() else { return };
    let before = iptv_app::player_opens(0);
    let mut app = launch(&home, Setup::new(Favorite::Not));
    playing(&mut app, before);
    toggle_favorite(&mut app);
    to_guide(&mut app);
    step(app.wait_for("role:button[Remove Local C from favorites]"));
    lands_in(&mut app, "All channels", "Local C");
    assert_eq!(iptv_app::player_opens(0), before + 1, "nothing retunes");
}

#[test]
fn a_group_chosen_over_the_resumed_channel_stays_through_a_favorite_edit() {
    let Some(home) = isolated!() else { return };
    let before = iptv_app::player_opens(0);
    let mut app = launch(&home, Setup::new(Favorite::Not));
    playing(&mut app, before);
    // The channel list over the video, then its groups: Sport.
    step(app.press_key("left"));
    step(app.wait_for("text:◂  All channels"));
    step(app.press_key("left"));
    step(app.wait_for_gone("text:◂  All channels", Duration::from_secs(3)));
    step(app.press_key("down"));
    step(app.press_key("down"));
    step(app.press_key("enter"));
    step(app.wait_for("text:◂  Sport"));
    step(app.press_key("backspace"));
    step(app.run_for(Duration::from_millis(500)));
    toggle_favorite(&mut app);
    to_guide(&mut app);
    step(app.wait_for("role:button[Remove Local C from favorites]"));
    lands_in(&mut app, "Sport", "Local C");
    assert_eq!(iptv_app::player_opens(0), before + 1, "nothing retunes");
}

#[test]
fn a_hidden_resumed_channel_focuses_nothing_in_its_place() {
    let Some(home) = isolated!() else { return };
    let before = iptv_app::player_opens(0);
    let mut app = launch(
        &home,
        Setup {
            hidden: true,
            ..Setup::new(Favorite::Here)
        },
    );
    playing(&mut app, before);
    to_guide(&mut app);
    step(app.wait_for("role:grid[All channels]"));
    assert!(
        !app.screen()
            .matches("id:guide-ui >> label:Local C")
            .unwrap()
    );
    assert!(
        channel_selected(&app, "Local A"),
        "{:?}",
        app.screen().texts()
    );
}

pub(super) fn set_pin(store: &mut Store) {
    // Generated PIN 2468, salt 0x63, PBKDF2-SHA256/210000.
    store
        .set_parental_credential(&iptv_store_sqlite::parental::ParentalCredential {
            salt: [0x63; 16],
            verifier: [
                108, 253, 222, 238, 40, 38, 77, 8, 100, 135, 138, 42, 133, 48, 171, 236, 123, 169,
                134, 85, 199, 28, 212, 46, 152, 192, 13, 230, 58, 195, 156, 119,
            ],
            recovery_verifier: [0; 32],
            failures: 0,
            retry_after: 0,
        })
        .unwrap();
}

pub(super) fn unlock(app: &mut Headless) {
    step(app.wait_for_within(
        "id:parental-layer >> text:Enter parental PIN",
        Duration::from_secs(20),
    ));
    for digit in "2468".chars() {
        step(app.press_key(&digit.to_string()));
    }
    step(app.press("id:parental-layer >> text:Continue"));
}

#[test]
fn a_locked_resumed_favorite_moves_the_guide_only_after_its_pin() {
    let Some(home) = isolated!() else { return };
    let before = iptv_app::player_opens(0);
    let locked = Setup {
        locked: true,
        ..Setup::new(Favorite::Here)
    };
    let mut app = launch(&home, locked);
    step(app.wait_for("id:parental-layer >> text:Enter parental PIN"));
    let path = home.data_dir().join("iptv.sqlite");
    let mut store = crate::isolated::open_database(&path).unwrap();
    let source = store.sources().unwrap()[0].id;
    let wall_second = || {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64
    };
    let now = wall_second();
    let attempted = store
        .import_status(source)
        .unwrap()
        .last_attempt_at
        .unwrap();
    // Keep the playlist fresh at the startup job's timestamp, even if it
    // has only shown the cached channels and has yet to read the new policy.
    let refresh_seconds = u32::try_from((now - attempted).max(0) + 1).unwrap();
    std::fs::write(
        home.path().join("Synthetic resume.m3u"),
        // Move C from row 2 to row 3 while its PIN prompt is open.
        M3U.replacen(
            "#EXTM3U\n",
            "#EXTM3U\n#EXTINF:-1 group-title=\"News\",Local D\nhttp://example.test/d\n",
            1,
        ),
    )
    .unwrap();
    store
        .set_source_policy(
            source,
            SourcePolicy {
                refresh_on_start: false,
                refresh_seconds,
                ..Default::default()
            },
        )
        .unwrap();
    drop(store);
    // Playlist refresh eligibility uses wall time, while the foreground
    // scheduler's timer uses the controlled app clock.
    step(app.wait_outside(
        "playlist refresh is due",
        Duration::from_secs(u64::from(refresh_seconds) + 5),
        || wall_second() >= now + i64::from(refresh_seconds),
    ));
    step(app.fast_forward(Duration::from_secs(60)));
    step(app.wait_outside(
        "periodic import stored the new channel",
        Duration::from_secs(10),
        || {
            crate::isolated::open_database(&path)
                .unwrap()
                .import_status(source)
                .unwrap()
                .counts
                .channels
                == 4
        },
    ));
    // The SQLite write can finish before the refreshed guide is published.
    step(app.wait_for_import("id:guide-ui >> label:Local D"));
    unlock(&mut app);
    playing(&mut app, before);
    to_guide(&mut app);
    lands_in(&mut app, "Favorites", "Local C");
}

#[test]
fn a_canceled_pin_leaves_the_guide_on_all_channels() {
    let Some(home) = isolated!() else { return };
    let before = iptv_app::player_opens(0);
    let locked = Setup {
        locked: true,
        ..Setup::new(Favorite::Here)
    };
    let mut app = launch(&home, locked);
    step(app.wait_for_within(
        "id:parental-layer >> text:Enter parental PIN",
        Duration::from_secs(20),
    ));
    step(app.press("id:parental-cancel"));
    step(app.wait_for_gone(
        "id:parental-layer >> text:Enter parental PIN",
        Duration::from_secs(5),
    ));
    step(app.wait_for("role:grid[All channels]"));
    assert_eq!(iptv_app::player_opens(0), before, "nothing plays");
    assert!(!iptv_app::player_has_source(0));
}

/// Tunes a new channel from a provider group, then drops the app to flush
/// the same queued writes a normal shutdown uses.
fn play_from_news(home: &Home, setup: Setup) {
    let mut app = resume(home, setup);
    select_group(&mut app, "News");
    tune_local_b(&mut app);
}

fn select_group(app: &mut Headless, group: &str) {
    step(app.open_guide_groups());
    step(app.press(&format!("id:guide-groups >> role:tab[{group}] >> nth=0")));
    step(app.press_key("right"));
    step(app.wait_for(&format!("role:grid[{group}]")));
}

fn tune_local_b(app: &mut Headless) {
    let before = iptv_app::player_opens(0);
    step(app.press("id:guide-ui >> label:Local B"));
    // The configured switch delay is 500 ms.
    step(app.run_for(Duration::from_millis(500)));
    step(
        app.wait_outside("Local B starts", Duration::from_secs(10), || {
            iptv_app::player_has_source(0) && iptv_app::player_opens(0) > before
        }),
    );
}

fn playing_named(app: &mut Headless, before: u64, name: &str) {
    step(app.wait_for_within(
        &format!("id:player-banner >> text:/{name}( · Synthetic resume)?$/"),
        Duration::from_secs(20),
    ));
    step(
        app.wait_outside("the resumed source opens", Duration::from_secs(5), || {
            iptv_app::player_has_source(0) && iptv_app::player_opens(0) > before
        }),
    );
}

fn relaunch_for(name: &str) -> Headless {
    let before = iptv_app::player_opens(0);
    let mut app = crate::cov_data::start();
    playing_named(&mut app, before, name);
    to_guide(&mut app);
    app
}

#[test]
fn a_named_group_is_restored_when_the_app_resumes_playback() {
    let Some(home) = isolated!() else { return };
    play_from_news(&home, Setup::new(Favorite::Not));
    lands_in(&mut relaunch_for("Local B"), "News", "Local B");
}

#[test]
fn retuning_the_same_channel_after_stop_remembers_its_new_group() {
    let Some(home) = isolated!() else { return };
    let mut app = resume(&home, Setup::new(Favorite::Not));
    tune_local_b(&mut app);
    step(app.press_remote(nsh_tv::RemoteKey::Stop));
    step(
        app.wait_outside("the player stops", Duration::from_secs(5), || {
            !iptv_app::player_has_source(0)
        }),
    );
    select_group(&mut app, "News");
    tune_local_b(&mut app);
    drop(app);

    lands_in(&mut relaunch_for("Local B"), "News", "Local B");
}

#[test]
fn a_combined_guide_restores_the_named_group_in_its_own_playlist() {
    let Some(home) = isolated!() else { return };
    play_from_news(&home, Setup::new(Favorite::HereBeside));
    let mut app = relaunch_for("Local B");
    lands_in(&mut app, "News", "Local B");
    step(app.wait_for("id:guide-header-details >> text:Synthetic resume · News"));
    drop(app);

    // The combined startup tune itself also writes the last channel.
    lands_in(&mut relaunch_for("Local B"), "News", "Local B");
}

#[test]
fn a_channel_that_left_its_saved_group_still_resumes() {
    let Some(home) = isolated!() else { return };
    play_from_news(&home, Setup::new(Favorite::Not));

    // News still exists, but the resumed channel is now in Sport.
    let m3u = M3U.replace(
        "group-title=\"News\",Local B",
        "group-title=\"Sport\",Local B",
    );
    let revised = iptv_providers::m3u::parse_m3u(&m3u);
    std::fs::write(home.path().join("Synthetic resume.m3u"), m3u).unwrap();
    let mut store = crate::isolated::open_database(home.data_dir().join("iptv.sqlite")).unwrap();
    let source = store.active_source().unwrap().unwrap();
    store
        .replace_catalog(source, &revised.groups, &revised.channels.items, &[], &[])
        .unwrap();
    drop(store);

    lands_in(&mut relaunch_for("Local B"), "All channels", "Local B");
}

#[test]
fn a_late_resume_without_a_saved_group_keeps_the_favorites_fallback() {
    let Some(home) = isolated!() else { return };
    let before = iptv_app::player_opens(0);
    let mut app = launch(
        &home,
        Setup {
            offer_all: false,
            resume_news: true,
            locked: true,
            ..Setup::new(Favorite::Here)
        },
    );
    unlock(&mut app);
    playing_named(&mut app, before, "Local B");
    to_guide(&mut app);
    lands_in(&mut app, "Favorites", "Local B");
    drop(app);

    let before = iptv_app::player_opens(0);
    let mut app = crate::cov_data::start();
    unlock(&mut app);
    playing_named(&mut app, before, "Local B");
    to_guide(&mut app);
    lands_in(&mut app, "Favorites", "Local B");
}

#[test]
fn a_fullscreen_zap_remembers_the_group_it_follows() {
    let Some(home) = isolated!() else { return };
    let mut app = resume(&home, Setup::new(Favorite::Not));
    select_group(&mut app, "News");
    tune_local_b(&mut app);
    select_group(&mut app, "Sport");

    // The Sport guide does not contain the playing Local B. A zap from
    // fullscreen follows News to its preceding channel, Local A.
    step(app.press("id:guide-preview"));
    let before = iptv_app::player_opens(0);
    step(app.press_remote(nsh_tv::RemoteKey::ChannelDown));
    step(app.run_for(Duration::from_millis(500)));
    playing_named(&mut app, before, "Local A");
    drop(app);

    lands_in(&mut relaunch_for("Local A"), "News", "Local A");
}

/// A resumed channel the viewer has since blocked in the guide is refused
/// before anything asks for its PIN: the guide's block comes first, as it
/// does for every other start. Today `resume::start` goes through
/// `live_tune::admitted` (the PIN) and only then `play`, so the PIN card
/// opens for a channel that is refused right after.
#[test]
fn a_resumed_channel_blocked_in_the_guide_is_refused_before_its_pin_is_asked() {
    let Some(home) = isolated!() else { return };
    let before = iptv_app::player_opens(0);
    let mut app = launch(
        &home,
        Setup {
            locked: true,
            blocked: true,
            ..Setup::new(Favorite::Not)
        },
    );
    const PIN: &str = "id:parental-layer >> text:Enter parental PIN";
    const REFUSED: &str = "text:Unblock this channel to play it.";
    step(app.wait_until(
        "the PIN card or the refusal",
        Duration::from_secs(20),
        |screen| screen.matches(PIN).unwrap() || screen.matches(REFUSED).unwrap(),
    ));
    assert!(
        !app.screen().matches(PIN).unwrap(),
        "the PIN was asked for a channel the guide blocks"
    );
    step(app.wait_for(REFUSED));
    assert_eq!(iptv_app::player_opens(0), before, "nothing was opened");
}
