//! Step B4a, part 2: a Sports start on a Stalker portal, pinned from the
//! viewer's side. The portal is a synthetic local server that counts the link
//! requests it receives per channel; the channels, games and the PIN are
//! synthetic too.
//!
//! 3e (plan section 5): the PIN is asked before the portal is asked for the
//! stream's address (here a protected tile that resumes behind a new PIN), so a viewer who cancels or fails the PIN costs the
//! provider no request. B4a moves the lookup into the start's own between,
//! after the reservation; this pin holds the order across that move.
//!
//! Test stability (docs/test-stability.md): the categories that apply, and how
//! each is avoided.
//!
//! - 1 (a mounted view is not a loaded one) and 5 (a negative read passes
//!   vacuously): the "no request before the PIN" read is made while the PIN
//!   prompt is on screen, and has a positive control in the same scenario:
//!   once the PIN is entered the same start asks the portal exactly once.
//!   A lookup that ran before the prompt would have been counted by the time
//!   the prompt shows (the prompt is the next step after it), so the negative
//!   read needs no quiet window.
//! - 4 (a base taken before the wait): the portal's count for the channel is
//!   read before the start that is expected to change it.
//! - 3 (the paused app clock): the wait for the request is `wait_outside` on
//!   the portal's own counter (a real socket on a worker), not on app time.
//! - isolation: the scenario runs in its own process (`sports_home!`).
//!
//! No sleeps, no retries, no longer timeouts.

use std::{
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

use iptv_providers::{
    HttpResponse,
    model::{ContentKind, MacAddress, Source, SourceConfig, StalkerCredentials},
    stalker::{parse_channel_page, parse_genres},
};

use nsh_core::{EventKind, EventPayload, MountItem, NodeId};
use serde_json::json;

use super::*;
use crate::sports_playback::launch_timed_import;

const GENRES: &str = r#"{"js":[{"id":"1","title":"Generated","censored":0}]}"#;

/// Three channels whose guide ids match the generated Sports guide. Their
/// address is a temporary link: the portal is asked for it at each start.
fn channels() -> String {
    let row = |id: u32, name: &str, number: u32, key: &str| {
        format!(
            concat!(
                r#"{{"id":"{id}","name":"{name}","number":"{number}","#,
                r#""cmd":"ffmpeg http://portal.example.test/link/{key}","tv_genre_id":"1","#,
                r#""use_http_tmp_link":"1","use_load_balancing":"0","xmltv_id":"{key}"}}"#,
            ),
            id = id,
            name = name,
            number = number,
            key = key,
        )
    };
    format!(
        r#"{{"js":{{"total_items":"3","max_page_items":"14","data":[{},{},{}]}}}}"#,
        row(100, "Local A", 1, "a"),
        row(101, "Local B", 2, "b"),
        row(102, "Local C", 3, "c"),
    )
}

/// A local portal: answers the handshake, the lineup and each link request
/// with the channel's real (local) stream, and counts the link requests.
struct Portal {
    url: String,
    links: Arc<Mutex<[usize; 3]>>,
    failing: Arc<AtomicBool>,
}

impl Portal {
    fn start(server: &Server) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let links = Arc::new(Mutex::new([0; 3]));
        let streams = ["/a.m3u8", "/b.m3u8", "/c.m3u8"].map(|path| server.url(path));
        let counted = Arc::clone(&links);
        let failing = Arc::new(AtomicBool::new(false));
        let switch = Arc::clone(&failing);
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let counted = Arc::clone(&counted);
                let streams = streams.clone();
                let failing = Arc::clone(&switch);
                std::thread::spawn(move || answer(stream, &counted, &streams, &failing));
            }
        });
        Self {
            url,
            links,
            failing,
        }
    }

    /// From now on every link request is counted and then refused (HTTP 500).
    fn refuse_links(&self) {
        self.failing.store(true, Ordering::SeqCst);
    }

    /// How many link requests the portal has seen for `channel` (0 = A).
    fn links(&self, channel: usize) -> usize {
        self.links.lock().unwrap()[channel]
    }
}

fn answer(
    mut stream: TcpStream,
    links: &Mutex<[usize; 3]>,
    streams: &[String; 3],
    failing: &AtomicBool,
) {
    let mut request = Vec::new();
    let mut buffer = [0; 2048];
    while !request.windows(4).any(|bytes| bytes == b"\r\n\r\n") {
        match stream.read(&mut buffer) {
            Ok(0) | Err(_) => return,
            Ok(n) => request.extend_from_slice(&buffer[..n]),
        }
    }
    let request = String::from_utf8_lossy(&request);
    let path = request.split_whitespace().nth(1).unwrap_or("");
    let action = path
        .split_once('?')
        .into_iter()
        .flat_map(|(_, query)| query.split('&'))
        .find_map(|pair| pair.strip_prefix("action="))
        .unwrap_or("");
    let library = path.contains("type=vod") || path.contains("type=series");
    let body = match action {
        // Movies and shows: an empty library, well formed.
        "get_categories" if library => r#"{"js":[]}"#.to_owned(),
        "get_ordered_list" if library => {
            r#"{"js":{"total_items":"0","max_page_items":"14","data":[]}}"#.to_owned()
        }
        "handshake" => r#"{"js":{"token":"generated-token","random":"generated-random"}}"#.into(),
        "get_profile" => r#"{"js":{"status":0,"watchdog_timeout":60}}"#.to_owned(),
        "get_genres" => GENRES.to_owned(),
        "get_ordered_list" => channels(),
        "create_link" => {
            let path = path.replace("%2F", "/").replace("%2f", "/");
            let channel = ["link/a", "link/b", "link/c"]
                .iter()
                .position(|marker| path.contains(marker))
                .expect("a link request for one of the generated channels");
            links.lock().unwrap()[channel] += 1;
            if failing.load(Ordering::SeqCst) {
                let _ = stream.write_all(
                    b"HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                );
                return;
            }
            format!(r#"{{"js":{{"cmd":"ffmpeg {}"}}}}"#, streams[channel])
        }
        _ => r#"{"js":{}}"#.to_owned(),
    };
    let _ = write!(
        stream,
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
}

/// The Sports fixture with its playlist replaced by the portal's lineup:
/// the same three channels and guide, the named ones behind the PIN.
fn launch_stalker(
    home: crate::isolated::Home,
    server: &Server,
    portal: &Portal,
    locked: &[&str],
    unlock_window: &'static str,
) -> Fixture {
    let portal_url = format!("{}/portal.php", portal.url);
    let locked: Vec<String> = locked.iter().map(|name| (*name).to_owned()).collect();
    launch_timed_import(
        home,
        server,
        two_live_games(crate::support::now(), true),
        move |path, source| {
            // Live channels only (the portal's movies and shows are not part
            // of this scenario), with the PIN protecting them.
            let file = path.parent().unwrap().join("settings.json");
            let (mut settings, _) =
                iptv_settings::Settings::from_json(&std::fs::read_to_string(&file).unwrap())
                    .unwrap();
            settings
                .set("playlists.include_vod", iptv_settings::Value::Bool(false))
                .unwrap();
            // The PIN protects live channels; how long an unlock lasts is the
            // scenario's choice.
            settings
                .set("parental.live_enabled", iptv_settings::Value::Bool(true))
                .unwrap();
            settings
                .set(
                    "parental.unlock_window",
                    iptv_settings::Value::choice(unlock_window),
                )
                .unwrap();
            std::fs::write(file, settings.to_json_string()).unwrap();
            let mut store = crate::isolated::open_database(path).unwrap();
            let name = store.source(source).unwrap().expect("stored").source.name;
            store
                .update_source(
                    source,
                    &Source {
                        name,
                        config: SourceConfig::Stalker(StalkerCredentials {
                            portal_url,
                            mac: MacAddress::parse("00:1A:79:00:00:43").unwrap(),
                            serial: None,
                            device_id: None,
                            device_id2: None,
                            signature: None,
                            signature2: None,
                            login: None,
                            password: None,
                        }),
                    },
                )
                .unwrap();
            let groups = parse_genres(&HttpResponse::ok(GENRES), ContentKind::Live).unwrap();
            let page = parse_channel_page(&HttpResponse::ok(channels())).unwrap();
            store
                .replace_catalog(source, &groups.items, &page.items.items, &[], &[])
                .unwrap();
            // A Stalker channel resolves only once the app has a portal
            // session, which the startup refresh opens.
            store
                .set_source_policy(source, iptv_store_sqlite::SourcePolicy::default())
                .unwrap();
            set_pin(&mut store);
            for channel in &page.items.items {
                // The fixture waits for the favourites' stars in the guide.
                store.set_favorite(source, &channel.id, true).unwrap();
                if locked.contains(&channel.name) {
                    store
                        .set_parental_blocked(
                            &iptv_core::parental::Target::live(source.0, channel.id.as_str()),
                            true,
                        )
                        .unwrap();
                }
            }
        },
        |_| {},
    )
}

/// Returning to a remembered game through Right asks the PIN again (its
/// channel was locked again by playing another one); the portal is asked for
/// the stream only after the PIN, and then once.
type Players = crate::recorded::Recorded<[Option<(NodeId, u64, String)>; 2]>;
type Seen = (NodeId, u64, String);

fn send(app: &mut Headless, (id, token, _): &Seen, name: &str) {
    let data = match name {
        "state" => json!({"token": token, "state": "ready"}),
        _ => json!({"token": token, "allowed": true}),
    };
    app.engine().control().dispatch_event(
        *id,
        EventKind::NativeEvent,
        EventPayload::Native {
            name: name.into(),
            data,
        },
    );
    app.settle();
}

/// Local B's game on the main player and Local C's on a tile beside it, both
/// started through the portal, Local C unlocked until restart. Returns the
/// recorded players, the two players, and the streams they were given.
fn game_and_tile(app: &mut Headless, server: &Server) -> (Players, Seen, Seen, [String; 2]) {
    let main = crate::vod_library::player(app);
    let players = Players::default();
    let observed = players.clone();
    app.observe(move |_, batch| {
        for item in &batch.items {
            if let MountItem::ComponentProps { id, props } = item {
                for (name, value) in props {
                    if name.as_ref() == "source"
                        && let Some(source) = value.as_ref()
                        && let Some(token) = source["token"].as_u64()
                        && let Some(url) = crate::support::upstream_source(source)["url"].as_str()
                    {
                        observed.record(|players| {
                            players[usize::from(*id != main)] = Some((*id, token, url.to_owned()))
                        });
                    }
                }
            }
        }
    });

    // Unlock Local C in the guide so the hub offers both games.
    let before_unlock = iptv_app::player_opens(0);
    step(app.press("id:guide-ui >> label:/Local C/"));
    step(app.run_for(DELAY));
    unlock(app);
    step(app.wait_for_gone(PIN_PROMPT, WAIT));
    wait_open(app, before_unlock);

    let before = iptv_app::player_opens(0);
    open_rail_item(app, "Sports hub");
    wait_text(app, "sports-focused-event", CURRENT_GAME);
    select(app);
    wait_open(app, before);
    step(app.long_press("id:sports-game >> text:Red Valley – Summit >> nth=0"));
    step(app.press("id:menu-panel >> role:menuitem[Add Local C live to multiview]"));
    step(app.run_for(DELAY));
    let expected = [server.url("/b.m3u8"), server.url("/c.m3u8")];
    let [game, tile] = players
        .wait(app, "both games published", WAIT, |p| {
            p[0].as_ref().is_some_and(|(_, _, url)| url == &expected[0])
                && p[1].as_ref().is_some_and(|(_, _, url)| url == &expected[1])
        })
        .map(Option::unwrap);
    send(app, &tile, "state");
    (players, game, tile, expected)
}

#[test]
fn a_protected_tile_asks_the_pin_before_the_portal_for_its_stream() {
    let Some(home) = sports_home!() else { return };
    let server = streams();
    let portal = Portal::start(&server);
    let mut fixture = launch_stalker(home, &server, &portal, &["Local C"], "until_restart");
    let app = &mut fixture.app;
    let (players, game, tile, expected) = game_and_tile(app, &server);

    // 4: the base is read after the tile's own start, before the start that
    // must not add a request early.
    let before = portal.links(2);
    // Relock, then resume the tile: its start needs the PIN again.
    send(app, &game, "test.parental.lock");
    send(app, &tile, "reauthorize");
    step(app.wait_for(PIN_PROMPT));
    assert_eq!(
        portal.links(2),
        before,
        "the portal was asked for the tile's stream before the PIN"
    );
    unlock(app);
    crate::parental::wait_for_unlock(app);
    let next_tile = players.wait(app, "the tile resumes after the PIN", WAIT, |p| {
        p[1].as_ref().is_some_and(|(id, token, url)| {
            *id == tile.0 && *token != tile.1 && url == &expected[1]
        })
    });
    send(app, next_tile[1].as_ref().unwrap(), "state");
    step(
        app.wait_outside("the portal's link for the tile", WAIT, || {
            portal.links(2) == before + 1
        }),
    );
}

/// The PIN and the reservation come first; then the portal refuses the link.
/// The start is rejected: the same event releases its reservation (pinned in
/// `iptv-presentation`'s tune state) and tells the hub the airing failed, which
/// is what the viewer sees. A start that gave up without rejecting would leave
/// the reservation staged and the hub silent.
///
/// The notice outlasts the hub's rebuild. The rejection reloads the hub, and
/// the game's channel is still locked (the PIN counts at the commit the failure
/// prevented), so the rebuilt hub no longer lists the game; the notice must
/// stay on screen anyway. The test reads it again once the rebuild of that
/// reload has landed (test-stability category 1: the wait is on the hub's own
/// counters, not on a quiet window; category 5: the screen is read after the
/// rebuild is applied, and the notice was read present before it).
#[test]
fn a_failed_lookup_after_the_pin_shows_the_airing_as_unavailable() {
    let Some(home) = sports_home!() else { return };
    let server = streams();
    let portal = Portal::start(&server);
    let mut fixture = launch_stalker(home, &server, &portal, &["Local C"], "until_restart");
    let app = &mut fixture.app;
    let (_players, game, tile, _expected) = game_and_tile(app, &server);

    let warning = "id:menu-panel >> text:This airing changed or is unavailable";
    let before = portal.links(2);
    let reloaded = iptv_app::sports_hub_reloaded();
    send(app, &game, "test.parental.lock");
    send(app, &tile, "reauthorize");
    step(app.wait_for(PIN_PROMPT));
    assert!(
        !app.screen().matches(warning).unwrap(),
        "control: nothing has failed yet"
    );
    portal.refuse_links();
    unlock(app);
    crate::parental::wait_for_unlock(app);
    step(app.wait_outside("the refused link request", WAIT, || {
        portal.links(2) == before + 1
    }));
    // The rejection reloads the hub: wait for the reload it asked for, then for
    // the rebuild of that reload to be applied.
    step(app.wait_outside("the rejection's hub reload", WAIT, || {
        iptv_app::sports_hub_reloaded() > reloaded
    }));
    let asked = iptv_app::sports_hub_reloaded();
    step(app.wait_outside("the hub's rebuild landed", WAIT, || {
        iptv_app::sports_hub_landed() >= asked
    }));
    step(app.run_for(DELAY));
    step(app.wait_for(warning));
}
