//! Emby through the native source admission, catalog and playback paths.
#![cfg(feature = "test-support")]

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::rc::Rc;
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};
use std::time::Duration;

use iptv_core::add_playlist::{FailureKind, ImportCounts, ImportFailure};
use iptv_core::vod::{Kind, Query};
use iptv_providers::Secret;
use iptv_providers::model::{EmbyAuth, EmbyCredentials, Source, SourceConfig};
use iptv_runtime::{Ports, Runtime, data};
use iptv_store_sqlite::{DatabaseKey, SourceId, Store};
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot};

struct Server {
    address: std::net::SocketAddr,
    expired: Arc<AtomicBool>,
    failed_stops: Arc<AtomicUsize>,
    failed_marks: Arc<AtomicUsize>,
    events: mpsc::UnboundedReceiver<(String, u64)>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Server {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let (events, received) = mpsc::unbounded_channel();
        let expired = Arc::new(AtomicBool::new(false));
        let flag = expired.clone();
        let failed_stops = Arc::new(AtomicUsize::new(1));
        let stop_failures = failed_stops.clone();
        let failed_marks = Arc::new(AtomicUsize::new(0));
        let mark_failures = failed_marks.clone();
        let thread = std::thread::spawn(move || {
            let mut position = 420_000_000;
            let mut watched = false;
            let mut episode_position = 600_000_000;
            let mut episode_watched = false;
            let mut sign_ins = 0;
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                stream
                    .set_write_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                let mut reader = BufReader::new(&mut stream);
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap() == 0 {
                    return;
                }
                let request = line
                    .split_whitespace()
                    .take(2)
                    .map(str::to_owned)
                    .collect::<Vec<_>>();
                let method = &request[0];
                let path = &request[1];
                let (route, query) = path.split_once('?').unwrap_or((path, ""));
                let mut token = false;
                let mut accepts_deflate = false;
                let mut length = 0;
                loop {
                    line.clear();
                    if reader.read_line(&mut line).unwrap() == 0 || line == "\r\n" {
                        break;
                    }
                    if let Some((key, value)) = line.split_once(':') {
                        if key.eq_ignore_ascii_case("x-emby-token") {
                            token = value.trim() == "generated-token";
                        }
                        if key.eq_ignore_ascii_case("accept-encoding") {
                            accepts_deflate = value.split(',').any(|name| name.trim() == "deflate");
                        }
                        if key.eq_ignore_ascii_case("content-length") {
                            length = value.trim().parse().unwrap();
                        }
                    }
                }
                let mut body = vec![0; length];
                reader.read_exact(&mut body).unwrap();
                let body: Value = serde_json::from_slice(&body).unwrap_or_default();
                let item = |id, title, kind| {
                    json!({
                        "Id": id, "Name": title, "Type": kind, "Overview": "Generated overview",
                        "ProductionYear": 2024, "CommunityRating": 7.8,
                    "DateCreated": if id == "movie-older" { "2024-01-01T00:00:00Z" } else {
                        "2024-02-01T00:00:00Z"
                    },
                        "RunTimeTicks": 3_600_000_000_u64,
                        "ImageTags": { "Primary": "generated-poster" },
                        "BackdropImageTags": ["generated-backdrop"]
                    })
                };
                let movie = |position, watched| {
                    let mut movie = item("movie-1", "Generated Voyage", "Movie");
                    movie["UserData"] =
                        json!({"PlaybackPositionTicks": position, "Played": watched});
                    movie
                };
                let (status, answer) = if route == "/emby/Users/AuthenticateByName" {
                    if method == "POST"
                        && body["Username"] == "generated-viewer"
                        && body["Pw"] == "generated-password"
                    {
                        flag.store(false, Ordering::SeqCst);
                        sign_ins += 1;
                        (
                            200,
                            json!({
                                "User": {"Id": "user-1"}, "ServerId": "generated-server",
                                "AccessToken": "generated-token"
                            }),
                        )
                    } else {
                        (401, Value::Null)
                    }
                } else if !token || flag.load(Ordering::SeqCst) {
                    (401, Value::Null)
                } else {
                    match route {
                        "/emby/System/Info/Public" if sign_ins == 1 => {
                            (200, json!({"ServerName": "Generated Cinema"}))
                        }
                        "/emby/Users/user-1/Views" => (
                            200,
                            json!({"Items": [
                                {"Id": "mixed", "Name": "Generated library", "CollectionType": null},
                                {"Id": "music", "Name": "Generated music", "CollectionType": "music"}
                            ]}),
                        ),
                        "/emby/Users/user-1/Items" if query.contains("IncludeItemTypes=Movie") => (
                            200,
                            json!({"Items": [movie(position, watched), item("movie-older", "A Generated Movie", "Movie")],
                                   "TotalRecordCount": 2}),
                        ),
                        "/emby/Users/user-1/Items" if query.contains("IncludeItemTypes=Series") => {
                            (
                                200,
                                json!({"Items": [item("show-1", "Generated Series", "Series")],
                                "TotalRecordCount": 1}),
                            )
                        }
                        "/emby/Users/user-1/Items/movie-1" => (200, movie(position, watched)),
                        "/emby/Users/user-1/Items/show-1" => {
                            (200, item("show-1", "Generated Series", "Series"))
                        }
                        "/emby/Users/user-1/Items/episode-1" | "/emby/Shows/show-1/Episodes" => {
                            let mut episode = item("episode-1", "Generated Special", "Episode");
                            episode["IndexNumber"] = json!(1);
                            episode["ParentIndexNumber"] = json!(0);
                            episode["UserData"] = json!({"PlaybackPositionTicks": episode_position,
                                "Played": episode_watched, "LastPlayedDate": "2024-02-01T00:00:00Z"});
                            let mut earlier = episode.clone();
                            earlier["UserData"]["LastPlayedDate"] = json!("2024-01-01T00:00:00Z");
                            earlier["UserData"]["PlaybackPositionTicks"] = json!(600_000_000);
                            earlier["UserData"]["Played"] = json!(false);
                            earlier["Id"] = json!("episode-earlier");
                            earlier["IndexNumber"] = json!(0);
                            if route.ends_with("Episodes") {
                                (
                                    200,
                                    json!({"Items": [earlier, episode], "TotalRecordCount": 2}),
                                )
                            } else {
                                (200, episode)
                            }
                        }
                        "/emby/Items/movie-1/PlaybackInfo" => (
                            200,
                            json!({
                                "PlaySessionId": "generated-direct",
                                "MediaSources": [{"Id": "media-1", "SupportsDirectPlay": true, "Container": "mp4"}]
                            }),
                        ),
                        "/emby/Items/episode-1/PlaybackInfo" => {
                            match body["StartTimeTicks"].as_u64() {
                                Some(600_000_000 | 610_000_000) => {
                                    assert_eq!(body["EnableDirectPlay"], true)
                                }
                                Some(100_000_000) => assert_eq!(body["EnableDirectPlay"], false),
                                other => panic!("unexpected playback offset: {other:?}"),
                            }
                            assert_eq!(
                                body["DeviceProfile"]["TranscodingProfiles"][0]["Protocol"],
                                "hls"
                            );
                            (
                                200,
                                json!({
                                    "PlaySessionId": "generated-hls", "MediaSources": [{
                                        "Id": "media-2", "TranscodingUrl": "/emby/Videos/episode-1/master.m3u8?api_key=generated-token&ApiKey=generated-token"
                                    }]
                                }),
                            )
                        }
                        "/emby/Sessions/Playing/Stopped"
                            if stop_failures
                                .try_update(Ordering::SeqCst, Ordering::SeqCst, |left| {
                                    left.checked_sub(1)
                                })
                                .is_ok() =>
                        {
                            let ticks = body["PositionTicks"].as_u64().unwrap();
                            let _ = events.send(("failed stop".into(), ticks));
                            (503, Value::Null)
                        }
                        _ if route.starts_with("/emby/Sessions/Playing") => {
                            let ticks = body["PositionTicks"].as_u64().unwrap();
                            if body["ItemId"] == "movie-1" {
                                position = ticks;
                            } else if body["ItemId"] == "episode-1" {
                                episode_position = ticks;
                            }
                            let _ = events.send((route.to_owned(), ticks));
                            (204, Value::Null)
                        }
                        "/emby/Users/user-1/PlayedItems/episode-1"
                            if mark_failures
                                .try_update(Ordering::SeqCst, Ordering::SeqCst, |left| {
                                    left.checked_sub(1)
                                })
                                .is_ok() =>
                        {
                            let _ = events.send(("failed mark played".into(), 0));
                            (503, Value::Null)
                        }
                        "/emby/Users/user-1/PlayedItems/movie-1"
                        | "/emby/Users/user-1/PlayedItems/episode-1" => {
                            if route.ends_with("/movie-1") {
                                watched = true;
                            } else {
                                episode_watched = true;
                            }
                            let _ = events.send((route.to_owned(), 0));
                            (200, Value::Null)
                        }
                        "/emby/Videos/ActiveEncodings" if method == "DELETE" => {
                            assert!(query.contains("PlaySessionId=generated-hls"));
                            let _ = events.send((route.to_owned(), 0));
                            (204, Value::Null)
                        }
                        _ => (404, Value::Null),
                    }
                };
                let body = if status == 204 {
                    String::new()
                } else {
                    answer.to_string()
                };
                let mut encoding_header = "";
                let mut body = body.into_bytes();
                if accepts_deflate && status == 200 && route == "/emby/Users/AuthenticateByName" {
                    // Reproduce Emby's raw deflate with a single final stored block.
                    let length = u16::try_from(body.len()).unwrap();
                    let mut raw = vec![0x01];
                    raw.extend(length.to_le_bytes());
                    raw.extend((!length).to_le_bytes());
                    raw.append(&mut body);
                    body = raw;
                    encoding_header = "Content-Encoding: deflate\r\n";
                }
                write!(stream, "HTTP/1.1 {status} Mock\r\nContent-Length: {}\r\n{encoding_header}Connection: close\r\n\r\n", body.len()).unwrap();
                stream.write_all(&body).unwrap();
            }
        });
        Self {
            address,
            expired,
            failed_stops,
            failed_marks,
            events: received,
            thread: Some(thread),
        }
    }

    fn login(&self, password: &str) -> Source {
        Source {
            name: "Generated host".into(),
            config: SourceConfig::Emby(EmbyCredentials {
                server_url: format!("http://{}", self.address),
                username: Secret::new("generated-viewer"),
                device_id: String::new(),
                auth: EmbyAuth::SignIn {
                    password: Secret::new(password),
                },
            }),
        }
    }

    async fn check_in(&mut self, route: &str, ticks: u64) {
        self.expect_event(&format!("/emby/{route}"), ticks).await;
    }

    async fn expect_event(&mut self, name: &str, ticks: u64) {
        let event = tokio::time::timeout(Duration::from_secs(10), self.events.recv())
            .await
            .expect("server check-in timed out")
            .unwrap();
        assert_eq!(event, (name.to_owned(), ticks));
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = TcpStream::connect(self.address);
        let result = self.thread.take().unwrap().join();
        if !std::thread::panicking() {
            result.unwrap();
        }
    }
}

async fn import(
    runtime: &Rc<Runtime>,
    source: Source,
    stored: Option<SourceId>,
    edit: bool,
) -> Result<ImportCounts, ImportFailure> {
    let (send, receive) = oneshot::channel();
    let send = std::cell::RefCell::new(Some(send));
    data::start_import(
        runtime,
        data::Job {
            source,
            stored,
            edit,
            epg_url: None,
            purpose: if stored.is_some() {
                data::Purpose::Refresh
            } else {
                data::Purpose::Add
            },
        },
        move |update| {
            if let data::Update::Done(result) = update
                && let Some(send) = send.borrow_mut().take()
            {
                let _ = send.send(result);
            }
        },
    );
    tokio::time::timeout(Duration::from_secs(20), receive)
        .await
        .expect("the Emby import did not complete")
        .unwrap()
}

#[tokio::test(flavor = "current_thread")]
async fn emby_import_play_resume_watch_and_reauthenticate() {
    tokio::task::LocalSet::new().run_until(async {
        let mut server = Server::start();
        let directory = tempfile::tempdir().unwrap();
        let key_bytes = [0x67; 32];
        let owner = Rc::new(Runtime::new(Ports::new(directory.path().into(), move |_| {
            Ok(DatabaseKey::from_bytes(key_bytes))
        })));
        owner.bind_tasks(
            |task| { drop(tokio::task::spawn_local(task)); },
            |duration| Box::pin(tokio::time::sleep(duration)),
        );
        owner.bind(|_| {});
        owner.load_settings();
        owner.start_services();
        assert_eq!(
            import(&owner, server.login("wrong-generated-password"), None, false)
                .await.unwrap_err().kind,
            FailureKind::Auth,
        );
        let counts = import(&owner, server.login("generated-password"), None, false).await.unwrap();
        assert_eq!(counts, ImportCounts { channels: 0, groups: 2, movies: 2, series: 1 });
        let store = Store::open_encrypted(directory.path().join("iptv.sqlite"), &DatabaseKey::from_bytes(key_bytes)).unwrap();
        let sources = store.sources().unwrap();
        assert_eq!(sources.len(), 1);
        assert_eq!(sources[0].name, "Generated Cinema");
        let id = sources[0].id;
        let source = store.source(id).unwrap().unwrap().source;
        let SourceConfig::Emby(credentials) = &source.config else { panic!("expected Emby") };
        assert!(matches!(&credentials.auth, EmbyAuth::Session { token, .. } if token.expose() == "generated-token"));
        assert!(!format!("{source:?}").contains("generated-token"));
        if let Some(done) = owner.pending_import_completion(id) {
            tokio::time::timeout(Duration::from_secs(10), done).await.unwrap();
        }

        let (movies, _, _, _) = owner.vod_catalog(Query { kind: Kind::Movie, sort: iptv_core::vod::Sort::Newest, ..Default::default() }, 0).await.unwrap();
        let movie = &movies[0];
        assert_eq!(movie.name, "Generated Voyage");
        assert_eq!(movie.progress.resume_ms(), 42_000);
        assert_eq!(movie.rating_x10, Some(78));
        let details = owner.vod_details(movie.key.clone()).await.unwrap();
        assert!(details.backdrop.as_deref().unwrap().ends_with("generated-backdrop"));
        let (mut playing, stream) = owner.vod_play(details, movie.key.clone(), false).await.unwrap();
        assert_eq!(playing.progress.resume_ms(), 42_000);
        assert!(stream.url.contains("/stream.mp4?Static=true"));
        assert!(!stream.url.contains("generated-token"));
        let mut observe = |position_ms, closing| {
            let sample = iptv_core::on_demand::Progress::observed(position_ms, None, false);
            let (ended, apply) = Runtime::prepare_vod_observation(
                &mut playing, &stream, Some(sample), false, closing,
            );
            assert!(!ended);
            apply.expect("the authenticated session receives the sample")(&owner);
        };
        observe(45_000, false);
        server.check_in("Sessions/Playing", 450_000_000).await;
        observe(50_000, false);
        server.check_in("Sessions/Playing/Progress", 500_000_000).await;
        observe(52_000, false);
        // The remote response still has 50 seconds (no new check-in was due).
        let while_playing = owner.vod_details(movie.key.clone()).await.unwrap();
        assert_eq!(while_playing.item.progress.resume_ms(), 52_000);
        observe(53_000, true);
        server.expect_event("failed stop", 530_000_000).await;
        server.check_in("Sessions/Playing/Stopped", 530_000_000).await;
        let details = owner.vod_details(movie.key.clone()).await.unwrap();
        assert_eq!(details.item.progress.resume_ms(), 53_000);
        let (_, stream) = owner.vod_play(details, movie.key.clone(), true).await.unwrap();
        owner.observe_vod_session(&stream, iptv_core::vod::Progress { position_ms: 0, ..Default::default() });
        server.check_in("Sessions/Playing", 0).await;
        // The local checkpoint can still take precedence while the played response is in flight.
        // Use the same terminal sample as the player for either ordering.
        owner.stop_vod_session(&stream, iptv_core::vod::Progress::observed(360_000, None, true), true);
        server.check_in("Sessions/Playing/Stopped", 3_600_000_000).await;
        server.check_in("Users/user-1/PlayedItems/movie-1", 0).await;
        assert!(owner.vod_details(movie.key.clone()).await.unwrap().item.progress.completed);

        let (shows, _, _, _) = owner.vod_catalog(Query { kind: Kind::Series, ..Default::default() }, 0).await.unwrap();
        let details = owner.vod_details(shows[0].key.clone()).await.unwrap();
        assert_eq!(details.seasons(), [0]);
        let episode = details.preferred_episode().unwrap().key.clone();
        assert!(episode.id.ends_with(":episode-1"));
        let (_, hls) = owner.vod_play(details.clone(), episode.clone(), false).await.unwrap();
        assert!(hls.url.contains("master.m3u8"));
        assert!(!hls.url.contains("generated-token"));
        assert_eq!(hls.timeline_offset_ms, 60_000);
        owner.observe_vod_session(&hls, iptv_core::vod::Progress { position_ms: 60_000, ..Default::default() });
        server.check_in("Sessions/Playing", 600_000_000).await;
        server.failed_stops.store(3, Ordering::SeqCst);
        owner.stop_vod_session(&hls, iptv_core::vod::Progress { position_ms: 61_000, ..Default::default() }, false);
        for _ in 0..3 {
            server.expect_event("failed stop", 610_000_000).await;
        }
        // Transcode cleanup follows terminal reporting, even when the stop
        // failed. Reopening details after connectivity returns replays it.
        server.check_in("Videos/ActiveEncodings", 0).await;
        let recovered = owner.vod_details(shows[0].key.clone()).await.unwrap();
        assert_eq!(recovered.preferred_episode().unwrap().progress.resume_ms(), 61_000);
        server.check_in("Sessions/Playing/Stopped", 610_000_000).await;
        let (playing, replacement) = owner.vod_reopen(
            details.clone(), episode.clone(), 10_000, Runtime::vod_seek_reopen_preference(hls.timeline_offset_ms),
        ).await.unwrap();
        assert_eq!(replacement.timeline_offset_ms, 10_000);
        assert_eq!(playing.progress.position_ms, 10_000);
        owner.stop_vod_session(&replacement, playing.progress, false);
        server.check_in("Videos/ActiveEncodings", 0).await;

        let (_, hls) = owner.vod_play(details, episode.clone(), false).await.unwrap();
        owner.observe_vod_session(&hls, iptv_core::vod::Progress { position_ms: 61_000, ..Default::default() });
        server.check_in("Sessions/Playing", 610_000_000).await;
        server.failed_marks.store(3, Ordering::SeqCst);
        owner.stop_vod_session(&hls, iptv_core::vod::Progress {
            position_ms: 360_000, completed: true, ..Default::default()
        }, true);
        server.check_in("Sessions/Playing/Stopped", 3_600_000_000).await;
        for _ in 0..3 {
            server.expect_event("failed mark played", 0).await;
        }
        server.check_in("Videos/ActiveEncodings", 0).await;
        owner.vod_details(shows[0].key.clone()).await.unwrap();
        // Only the failed played marker is replayed.
        server.check_in("Users/user-1/PlayedItems/episode-1", 0).await;
        let recovered = owner.vod_details(shows[0].key.clone()).await.unwrap();
        assert!(recovered.preferred_episode().unwrap().progress.completed);

        let (_, hls) = owner.vod_reopen(
            recovered, episode, 10_000, iptv_providers::emby::StreamPreference::Transcode,
        ).await.unwrap();
        owner.observe_vod_session(&hls, iptv_core::vod::Progress { position_ms: 10_000, ..Default::default() });
        server.check_in("Sessions/Playing", 100_000_000).await;
        server.failed_stops.store(3, Ordering::SeqCst);
        owner.stop_vod_session(&hls, iptv_core::vod::Progress {
            position_ms: 360_000, completed: true, ..Default::default()
        }, true);
        for _ in 0..3 {
            server.expect_event("failed stop", 3_600_000_000).await;
        }
        // A healthy played endpoint is still used while Stopped is unavailable.
        server.check_in("Users/user-1/PlayedItems/episode-1", 0).await;
        server.check_in("Videos/ActiveEncodings", 0).await;
        owner.vod_details(shows[0].key.clone()).await.unwrap();
        server.check_in("Sessions/Playing/Stopped", 3_600_000_000).await;
        server.check_in("Users/user-1/PlayedItems/episode-1", 0).await;

        server.expired.store(true, Ordering::SeqCst);
        let err = owner.vod_details(movie.key.clone()).await.unwrap_err();
        assert_eq!(err.unavailable_reason(), Some(iptv_runtime::model::EMBY_SIGN_IN));
        assert_eq!(import(&owner, source, Some(id), false).await.unwrap_err().kind, FailureKind::Auth);
        assert_eq!(import(&owner, server.login("generated-password"), Some(id), true).await.unwrap(), counts);
        assert!(owner.vod_details(movie.key.clone()).await.unwrap().item.progress.completed);
        data::delete(&owner, id).await.unwrap();
        assert!(store.source(id).unwrap().is_none());
        assert!(owner.drain_services());
    }).await;
}
