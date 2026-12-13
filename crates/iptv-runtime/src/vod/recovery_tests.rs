//! Native playback policy, episode coordinates and stale detail admission.
use super::*;
use iptv_providers::{
    ContentId,
    model::{MacAddress, Source, StalkerCredentials, VodItem},
    stalker::{PortalMode, StalkerPortal, StalkerSession},
};
use std::{
    io::{Read, Write},
    net::TcpListener,
    rc::Rc,
    sync::{Arc, Mutex},
    time::Duration,
};

struct Provider {
    url: String,
    requests: Arc<Mutex<Vec<String>>>,
    task: Option<std::thread::JoinHandle<()>>,
    finished: std::sync::mpsc::Receiver<()>,
}
impl Provider {
    fn new(responses: Vec<&'static str>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let requests = Arc::new(Mutex::new(Vec::new()));
        let seen = requests.clone();
        let (done, finished) = std::sync::mpsc::channel();
        let task = std::thread::spawn(move || {
            for body in responses {
                let (mut stream, _) = listener.accept().unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                let mut request = Vec::new();
                while !request.windows(4).any(|part| part == b"\r\n\r\n") {
                    let mut byte = [0];
                    stream.read_exact(&mut byte).unwrap();
                    request.push(byte[0]);
                    assert!(request.len() < 16_384);
                }
                seen.lock().unwrap().push(
                    String::from_utf8(request)
                        .unwrap()
                        .lines()
                        .next()
                        .unwrap()
                        .to_owned(),
                );
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
            }
            let _ = done.send(());
        });
        Self {
            url,
            requests,
            task: Some(task),
            finished,
        }
    }
    fn finish(&mut self) -> Vec<String> {
        self.finished
            .recv_timeout(Duration::from_secs(5))
            .expect("provider fixture did not finish");
        self.task.take().unwrap().join().unwrap();
        self.requests.lock().unwrap().clone()
    }
}

#[test]
fn xtream_movie_and_episode_resolution_checks_public_accounts_and_keeps_lan_origins() {
    use iptv_providers::{Secret, model::XtreamCredentials};
    for (server, public_only) in [
        ("https://panel.example.test", true),
        ("http://127.0.0.1:8080", false),
        ("http://10.0.0.2:8080", false),
    ] {
        for episode in [false, true] {
            let directory = tempfile::tempdir().unwrap();
            let database_key = crate::model::DatabaseKey::from_bytes([0x56; 32]);
            let config = SourceConfig::Xtream(XtreamCredentials {
                server_url: server.into(),
                username: Secret::new("generated-viewer"),
                password: Secret::new("generated-password"),
                user_agent: Some("Generated-Player/1.0".into()),
            });
            let mut store = iptv_store_sqlite::Store::open_encrypted(
                directory.path().join("iptv.sqlite"),
                &database_key,
            )
            .unwrap();
            let source = store
                .add_source(&Source {
                    name: "Generated playback policy".into(),
                    config: config.clone(),
                })
                .unwrap();
            let movie = iptv_providers::xtream::parse_vod_streams(
                &iptv_providers::HttpResponse::ok(r#"[{"stream_id":56,"name":"Generated movie"}]"#),
            )
            .unwrap();
            let series =
                iptv_providers::xtream::parse_series_list(&iptv_providers::HttpResponse::ok(
                    r#"[{"series_id":56,"name":"Generated series"}]"#,
                ))
                .unwrap();
            store
                .replace_catalog(source, &[], &[], &movie.items, &series.items)
                .unwrap();
            let parent = Key {
                source: source.0,
                kind: if episode { Kind::Series } else { Kind::Movie },
                id: if episode {
                    &series.items[0].id
                } else {
                    &movie.items[0].id
                }
                .to_string(),
            };
            // Seed only metadata and the locator: no HTTP connection or playback
            // URL is cached, including for the public example.test account.
            let details = Details {
                backdrop: None,
                trailer: None,
                incarnation: store.source_incarnation(source).unwrap(),
                item: store.vod_card(&parent).unwrap().unwrap(),
                episodes: vec![],
                resume_episode: None,
            };
            drop(store);
            let owner = Runtime::new(crate::Ports::new(directory.path().into(), move |_| {
                Ok(database_key.clone())
            }));
            owner.start_services();
            let key = if episode {
                Key {
                    kind: Kind::Episode,
                    id: "generated-episode".into(),
                    ..parent.clone()
                }
            } else {
                parent.clone()
            };
            for extension in ["mp4", "mkv"] {
                owner.vod.entries.lock().unwrap().insert(
                    key.clone(),
                    Entry {
                        incarnation: details.incarnation.clone(),
                        config: config.clone(),
                        locator: StreamLocator::Xtream {
                            stream_id: 56,
                            container_extension: Some(extension.into()),
                        },
                        parent: episode.then(|| parent.clone()),
                        episode: None,
                    },
                );
                let (_, stream) = owner
                    .services()
                    .block_on(owner.vod_play(details.clone(), key.clone(), false))
                    .unwrap();
                let kind = if episode { "series" } else { "movie" };
                assert_eq!(
                    stream.url,
                    format!("{server}/{kind}/generated-viewer/generated-password/56.{extension}")
                );
                assert_eq!(stream.public_only, public_only);
                assert_eq!(stream.header("User-Agent"), Some("Generated-Player/1.0"));
            }
            assert!(owner.drain_services());
        }
    }
}

#[cfg(feature = "test-support")]
#[test]
fn xtream_retries_refresh_movie_and_episode_locators_and_keep_the_lan_policy() {
    use iptv_providers::{HttpResponse, Secret, model::XtreamCredentials};
    for episode in [false, true] {
        let mut provider = Provider::new(if episode {
            vec![
                r#"{"episodes":{"1":[{"id":56,"episode_num":1,"container_extension":"mp4"}]}}"#,
                r#"{"episodes":{"1":[{"id":56,"episode_num":1,"container_extension":"mkv"}]}}"#,
            ]
        } else {
            vec![
                r#"{"movie_data":{"stream_id":56,"container_extension":"mp4"}}"#,
                r#"{"movie_data":{"stream_id":56,"container_extension":"mkv"}}"#,
            ]
        });
        let directory = tempfile::tempdir().unwrap();
        let database_key = crate::model::DatabaseKey::from_bytes([0x57; 32]);
        let mut store = iptv_store_sqlite::Store::open_encrypted(
            directory.path().join("iptv.sqlite"),
            &database_key,
        )
        .unwrap();
        let source = store
            .add_source(&Source {
                name: "Generated retry policy".into(),
                config: SourceConfig::Xtream(XtreamCredentials {
                    server_url: provider.url.clone(),
                    username: Secret::new("generated-viewer"),
                    password: Secret::new("generated-password"),
                    user_agent: None,
                }),
            })
            .unwrap();
        let movies = iptv_providers::xtream::parse_vod_streams(&HttpResponse::ok(
            r#"[{"stream_id":56,"name":"Generated movie"}]"#,
        ))
        .unwrap();
        let series = iptv_providers::xtream::parse_series_list(&HttpResponse::ok(
            r#"[{"series_id":56,"name":"Generated series"}]"#,
        ))
        .unwrap();
        store
            .replace_catalog(source, &[], &[], &movies.items, &series.items)
            .unwrap();
        let key = Key {
            source: source.0,
            kind: if episode { Kind::Series } else { Kind::Movie },
            id: if episode {
                &series.items[0].id
            } else {
                &movies.items[0].id
            }
            .to_string(),
        };
        drop(store);
        let owner = Runtime::new(crate::Ports::new(directory.path().into(), move |_| {
            Ok(database_key.clone())
        }));
        owner.start_services();
        let mut incarnation = None;
        for extension in ["mp4", "mkv"] {
            let details = if let Some(previous) = incarnation {
                owner
                    .services()
                    .block_on(owner.vod_retry_details(key.clone(), previous))
            } else {
                owner.services().block_on(owner.vod_details(key.clone()))
            }
            .unwrap();
            incarnation = Some(details.incarnation.clone());
            let selected = if episode {
                details.episodes[0].key.clone()
            } else {
                key.clone()
            };
            let (_, stream) = owner
                .services()
                .block_on(owner.vod_play(details, selected, false))
                .unwrap();
            assert!(!stream.public_only);
            let kind = if episode { "series" } else { "movie" };
            assert_eq!(
                stream.url,
                format!(
                    "{}/{kind}/generated-viewer/generated-password/56.{extension}",
                    provider.url,
                )
            );
        }
        let requests = provider.finish();
        let action = if episode {
            "action=get_series_info"
        } else {
            "action=get_vod_info"
        };
        assert_eq!(requests.len(), 2);
        assert!(requests.iter().all(|request| request.contains(action)));
        assert!(owner.drain_services());
    }
}

fn fixture(url: &str, embedded: Vec<u32>) -> (tempfile::TempDir, Rc<Runtime>, Key) {
    let directory = tempfile::tempdir().unwrap();
    let key = crate::model::DatabaseKey::from_bytes([0x79; 32]);
    let credentials = StalkerCredentials {
        portal_url: format!("{url}/c/"),
        mac: MacAddress::parse("00:1A:79:00:00:79").unwrap(),
        serial: None,
        device_id: None,
        device_id2: None,
        signature: None,
        signature2: None,
        login: None,
        password: None,
    };
    let config = SourceConfig::Stalker(credentials.clone());
    let mut store =
        iptv_store_sqlite::Store::open_encrypted(directory.path().join("iptv.sqlite"), &key)
            .unwrap();
    let source = store
        .add_source(&Source {
            name: "Generated series source".into(),
            config: config.clone(),
        })
        .unwrap();
    let native = embedded.is_empty();
    let series = VodItem {
        id: ContentId::from_stored("generated-series"),
        provider_id: Some("79".into()),
        name: "Generated series".into(),
        groups: vec![],
        poster: None,
        plot: None,
        year: None,
        rating_x10: None,
        added: None,
        duration_secs: None,
        stream: StreamLocator::Stalker {
            cmd: "ffmpeg /media/generated-file".into(),
            link: Default::default(),
        },
        is_series: true,
        episode_numbers: embedded,
    };
    if native {
        let item = iptv_providers::model::Series {
            id: series.id.clone(),
            provider_id: series.provider_id.clone(),
            name: series.name.clone(),
            groups: vec![],
            poster: None,
            plot: None,
            year: None,
            rating_x10: None,
            last_modified: None,
        };
        store
            .replace_catalog(source, &[], &[], &[], &[item])
            .unwrap();
    } else {
        store
            .replace_catalog(source, &[], &[], &[series], &[])
            .unwrap();
    }
    drop(store);
    let owner = Rc::new(Runtime::new(crate::Ports::new(
        directory.path().into(),
        move |_| Ok(key.clone()),
    )));
    owner.start_services();
    owner.bind_tasks(drop, |_| Box::pin(std::future::pending()));
    let portal = StalkerPortal::from_credentials(
        &credentials,
        &iptv_providers::stalker::endpoint_candidates(&credentials.portal_url).unwrap()[0],
        PortalMode::Simple,
    )
    .unwrap();
    let session = StalkerSession::new(portal);
    owner
        .vod
        .sessions
        .lock()
        .unwrap()
        .insert(source.0, (config, session.clone()));
    let schedule = iptv_guide::EpgSchedule::new(vec![], Default::default(), 0).with_playback(Some(
        iptv_guide::playback::PlaybackContext::stalker(session),
    ));
    owner
        .catalog
        .schedule_parts()
        .borrow_mut()
        .insert(source, Rc::new(schedule));
    (
        directory,
        owner,
        Key {
            source: source.0,
            kind: Kind::Series,
            id: "generated-series".into(),
        },
    )
}

#[test]
fn embedded_stalker_episodes_keep_coordinates_and_reject_forged_or_stale_details() {
    let mut provider = Provider::new(vec![
        r#"{"js":{"cmd":"ffmpeg https://example.test/generated-episode.ts"}}"#,
    ]);
    let (_directory, owner, key) = fixture(&provider.url, vec![2, 4]);
    let details = owner
        .services()
        .block_on(owner.vod_details(key.clone()))
        .unwrap();
    assert_eq!(
        details
            .episodes
            .iter()
            .map(|e| e.number)
            .collect::<Vec<_>>(),
        [2, 4]
    );
    assert!(
        provider.requests.lock().unwrap().is_empty(),
        "embedded discovery must not open another provider stream"
    );
    let episode = details.episodes[1].key.clone();
    let mut forged = details.clone();
    forged.incarnation = "generated-obsolete-incarnation".into();
    assert!(
        owner
            .services()
            .block_on(owner.vod_play(forged, episode.clone(), false))
            .is_err()
    );
    let (playing, stream) = owner
        .services()
        .block_on(owner.vod_play(details.clone(), episode.clone(), false))
        .unwrap();
    assert_eq!(playing.parent, Some(key.clone()));
    assert_eq!(playing.details.resume_episode, Some(episode.clone()));
    assert_eq!(stream.url, "https://example.test/generated-episode.ts");
    let requests = provider.finish();
    assert_eq!(requests.len(), 1);
    assert!(requests[0].contains("action=create_link") && requests[0].contains("series=4"));
    let progress = Progress::observed(15_000, Some(60_000), false);
    owner
        .services()
        .block_on(owner.vod_save_progress(
            episode.clone(),
            Some(key.clone()),
            progress,
            details.incarnation.clone(),
        ))
        .unwrap();
    // Neither an absent episode parent nor another source's parent is authority.
    assert!(
        owner
            .services()
            .block_on(owner.vod_save_progress(
                episode.clone(),
                None,
                Progress::default(),
                details.incarnation.clone()
            ))
            .is_err()
    );
    let mut wrong_parent = key.clone();
    wrong_parent.source += 1;
    assert!(
        owner
            .services()
            .block_on(owner.vod_save_progress(
                episode,
                Some(wrong_parent),
                Progress::default(),
                details.incarnation.clone()
            ))
            .is_err()
    );
    let repeated = owner.services().block_on(owner.vod_details(key)).unwrap();
    assert_eq!(repeated.episodes[1].progress, progress);
    assert!(owner.drain_services());
}

#[test]
fn pending_episode_survives_reorder_but_expires_on_removal_before_publication() {
    const EMPTY: &str = r#"{"js":[]}"#;
    const LINK: &str = r#"{"js":{"cmd":"ffmpeg https://example.test/generated-four.ts"}}"#;
    let mut provider = Provider::new(vec![
        r#"{"js":[{"id":"row","name":"Generated season","season_number":1,"cmd":"ffmpeg /media/sample","series":[2,4]}]}"#,
        EMPTY,
        LINK,
        r#"{"js":[{"id":"row","name":"Generated season","season_number":1,"cmd":"ffmpeg /media/sample","series":[1,2,4]}]}"#,
        EMPTY,
        LINK,
        r#"{"js":[{"id":"row","name":"Generated season","season_number":1,"cmd":"ffmpeg /media/sample","series":[1,2,5]}]}"#,
        EMPTY,
        r#"{"js":{"cmd":"ffmpeg https://example.test/generated-five.ts"}}"#,
    ]);
    let (_directory, owner, series) = fixture(&provider.url, vec![]);
    owner.services().block_on(async {
        let original = owner.vod_details(series.clone()).await.unwrap();
        let fourth = original.episodes[1].key.clone();
        let mut authority = None;
        for removed in [false, true] {
            let (arrived, waiting) = tokio::sync::oneshot::channel();
            let (release, held) = tokio::sync::oneshot::channel();
            *owner.vod.playback_completion.lock().unwrap() = Some((arrived, held));
            let mut play = std::pin::pin!(owner.vod_play(original.clone(), fourth.clone(), false));
            tokio::select! {
                _ = &mut play => panic!("episode resolved before the final read"),
                result = tokio::time::timeout(Duration::from_secs(5), waiting) => result.unwrap().unwrap(),
            }
            let older = owner.vod.begin_series_read(&series);
            let fresh = owner
                .vod_retry_details(series.clone(), original.incarnation.clone())
                .await
                .unwrap();
            assert!(owner.vod.accept_series(older, &original).is_err());
            assert_eq!(fresh.episodes[2].key == fourth, !removed);
            release.send(()).unwrap();
            let result = play.await;
            if removed {
                assert!(result.is_err(), "a removed locator survived the refresh");
                let publication = authority.take().unwrap();
                assert!(!owner.validate_vod_publication(publication).await);
                let stale = owner.vod_play(original.clone(), fourth.clone(), false);
                assert!(stale.await.is_err());
                let fifth = fresh.episodes[2].key.clone();
                let (playing, _) = owner.vod_play(fresh, fifth.clone(), false).await.unwrap();
                assert_eq!(playing.key, fifth);
            } else {
                let (playing, _) = result.unwrap();
                assert_eq!(playing.key, fourth);
                let captured = owner.vod_publication_authority(&playing).unwrap();
                let cached = std::mem::take(&mut *owner.vod.entries.lock().unwrap());
                assert!(
                    owner.validate_vod_publication(captured.clone()).await,
                    "cache eviction cannot withdraw an accepted episode"
                );
                *owner.vod.entries.lock().unwrap() = cached;
                authority = Some(captured);
            }
        }
    });
    let requests = provider.finish();
    assert_eq!(requests.len(), 9);
    assert!(requests[2].contains("series=4"));
    assert!(requests[5].contains("series=4"));
    assert!(requests[8].contains("series=5"));
    assert!(owner.drain_services());
}

#[test]
fn episode_details_and_resume_see_queued_watched_marks_and_positions() {
    use std::{
        sync::mpsc,
        task::{Context, Waker},
    };

    let mut provider = Provider::new(vec![
        r#"{"js":{"cmd":"ffmpeg https://example.test/generated-episode.ts"}}"#,
    ]);
    let (_directory, owner, series) = fixture(&provider.url, vec![2, 4]);
    let services = owner.services();
    let details = services
        .block_on(owner.vod_details(series.clone()))
        .unwrap();
    let first = details.episodes[0].key.clone();
    let second = details.episodes[1].key.clone();
    let watched = Progress::observed(60_000, Some(60_000), true);
    let resume = Progress::observed(15_000, Some(60_000), false);

    let (entered, busy) = mpsc::channel();
    let (release, held) = mpsc::channel::<()>();
    let _hold = services.call(move |_| {
        let _ = entered.send(());
        let _ = held.recv();
        Ok(())
    });
    busy.recv_timeout(Duration::from_secs(5)).unwrap();
    for (episode, progress) in [(first.clone(), watched), (second.clone(), resume)] {
        owner.queue_vod_progress(
            episode,
            Some(series.clone()),
            progress,
            details.incarnation.clone(),
        );
    }

    let (updated, playback) = services.block_on(async {
        let mut updated = std::pin::pin!(owner.vod_details(series));
        let mut playback = std::pin::pin!(owner.vod_play(details, second.clone(), false));
        // Drive the reads through parental ancestry checks. A read without
        // the progress fence has time to take the prior committed snapshot.
        for _ in 0..4 {
            let mut cx = Context::from_waker(Waker::noop());
            assert!(updated.as_mut().poll(&mut cx).is_pending());
            assert!(playback.as_mut().poll(&mut cx).is_pending());
            services.read(|_| Ok(())).await.unwrap();
        }
        release.send(()).unwrap();
        tokio::join!(updated, playback)
    });
    let updated = updated.unwrap();
    assert_eq!(updated.episodes[0].progress, watched);
    assert_eq!(updated.episodes[1].progress, resume);
    assert_eq!(updated.resume_episode, Some(second));
    assert_eq!(playback.unwrap().0.progress, resume);
    assert_eq!(provider.finish().len(), 1);
}

#[test]
fn native_stalker_season_pages_end_on_empty_and_preserve_opaque_commands() {
    let mut provider = Provider::new(vec![
        r#"{"js":[{"id":"season-three","video_id":"generated-video","is_season":true,"season_number":3}]}"#,
        r#"{"js":[{"id":"opaque-four","name":"Generated episode four","is_episode":true,"episode_num":4,"cmd":"ffmpeg /media/generated-opaque"}]}"#,
        r#"{"js":[]}"#,
        r#"{"js":[]}"#,
        r#"{"js":{"cmd":"ffmpeg https://example.test/generated-four.ts"}}"#,
    ]);
    let (_directory, owner, key) = fixture(&provider.url, vec![]);
    let details = owner
        .services()
        .block_on(owner.vod_details(key.clone()))
        .unwrap();
    assert_eq!(details.episodes.len(), 1);
    assert_eq!(
        (details.episodes[0].season, details.episodes[0].number),
        (3, 4)
    );
    let (playing, stream) = owner
        .services()
        .block_on(owner.vod_play(details.clone(), details.episodes[0].key.clone(), false))
        .unwrap();
    assert_eq!(playing.parent, Some(key));
    assert_eq!(stream.url, "https://example.test/generated-four.ts");
    let requests = provider.finish();
    assert_eq!(
        requests.len(),
        5,
        "discovery must stop at the acknowledged empty pages"
    );
    assert!(requests[1].contains("season_id=season-three"));
    assert!(requests[1].contains("movie_id=generated-video"));
    assert!(requests[4].contains("series=4"));
    assert!(requests[4].contains("generated-opaque"));
    assert!(owner.drain_services());
}

#[test]
fn repeated_native_pages_stop_when_no_new_episode_identity_was_discovered() {
    let body = r#"{"js":[{"id":"generated-file","name":"Generated season two","cmd":"ffmpeg /media/generated-file","season_number":2,"series":[2,4]}]}"#;
    let mut provider = Provider::new(vec![body, body]);
    let (_directory, owner, key) = fixture(&provider.url, vec![]);
    let details = owner.services().block_on(owner.vod_details(key)).unwrap();
    assert_eq!(
        details
            .episodes
            .iter()
            .map(|e| (e.season, e.number))
            .collect::<Vec<_>>(),
        [(2, 2), (2, 4)]
    );
    assert_eq!(
        provider.finish().len(),
        2,
        "a repeating portal page must not duplicate episodes or spend the full request budget"
    );
    assert!(owner.drain_services());
}

#[test]
fn canceling_a_focused_preview_closes_its_pending_provider_request() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let cancel = iptv_import::CancelToken::new();
    let interrupt = cancel.clone();
    let (closed, observed) = std::sync::mpsc::channel();
    let task = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut header = Vec::new();
        while !header.ends_with(b"\r\n\r\n") {
            let mut byte = [0];
            stream.read_exact(&mut byte).unwrap();
            header.push(byte[0]);
            assert!(header.len() < 16_384);
        }
        interrupt.cancel();
        let mut byte = [0];
        let ended = match stream.read(&mut byte) {
            Ok(0) => true,
            Err(e) => matches!(
                e.kind(),
                std::io::ErrorKind::ConnectionReset | std::io::ErrorKind::ConnectionAborted
            ),
            _ => false,
        };
        closed.send(ended).unwrap();
    });
    let (_directory, owner, key) = fixture(&url, vec![]);
    assert!(
        owner
            .services()
            .block_on(owner.vod_preview(key, cancel))
            .is_err()
    );
    assert!(
        observed.recv_timeout(Duration::from_secs(6)).unwrap(),
        "canceled preview retained its provider connection"
    );
    task.join().unwrap();
    assert!(owner.vod.entries.lock().unwrap().is_empty());
}

#[test]
fn focused_movie_preview_enriches_missing_metadata_without_registering_playback() {
    let mut provider = Provider::new(vec![concat!(
        r#"{"info":{"plot":"Generated detailed plot","releasedate":"2024-02-01","rating":"8.2","duration_secs":5400},"#,
        r#""movie_data":{"stream_id":1,"name":"Generated movie","container_extension":"mp4"}}"#,
    )]);
    let directory = tempfile::tempdir().unwrap();
    let database_key = crate::model::DatabaseKey::from_bytes([0x79; 32]);
    let mut store = iptv_store_sqlite::Store::open_encrypted(
        directory.path().join("iptv.sqlite"),
        &database_key,
    )
    .unwrap();
    let source = store
        .add_source(&Source {
            name: "Generated preview source".into(),
            config: SourceConfig::Xtream(iptv_providers::model::XtreamCredentials {
                server_url: provider.url.clone(),
                username: iptv_providers::Secret::new("generated"),
                password: iptv_providers::Secret::new("generated"),
                user_agent: None,
            }),
        })
        .unwrap();
    let movies = iptv_providers::xtream::parse_vod_streams(&iptv_providers::HttpResponse::ok(
        r#"[{"stream_id":1,"name":"Generated movie","container_extension":"mp4"}]"#,
    ))
    .unwrap();
    let key = Key {
        source: source.0,
        kind: Kind::Movie,
        id: movies.items[0].id.as_str().into(),
    };
    store
        .replace_catalog(source, &[], &[], &movies.items, &[])
        .unwrap();
    drop(store);
    let owner = Rc::new(Runtime::new(crate::Ports::new(
        directory.path().into(),
        move |_| Ok(database_key.clone()),
    )));
    owner.start_services();
    owner.bind_tasks(drop, |_| Box::pin(std::future::pending()));
    let details = owner
        .services()
        .block_on(owner.vod_preview(key, iptv_import::CancelToken::new()))
        .unwrap();
    assert_eq!(details.item.year, Some(2024));
    assert_eq!(details.item.rating_x10, Some(82));
    assert_eq!(details.item.duration_secs, Some(5400));
    assert_eq!(
        details.item.plot.as_deref(),
        Some("Generated detailed plot")
    );
    assert!(owner.vod.entries.lock().unwrap().is_empty());
    assert_eq!(provider.finish().len(), 1);
}
