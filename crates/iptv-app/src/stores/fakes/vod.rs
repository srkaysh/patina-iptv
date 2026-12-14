//! Scriptable in-memory catalog used by VOD's store and page tests.

use std::{cell::RefCell, rc::Rc};

use iptv_core::parental::Target;
use iptv_core::playback::PlaySource;
use iptv_core::vod::{
    Card, DISCOVERY_PAGE, Details, DiscoveryPage, Key, Kind, Playing, Progress, Sort,
};
use iptv_library::SourceId;
use iptv_runtime::model::{VodListPage as ListPage, VodListQuery as ListQuery};

use crate::stores::{
    ports::BoxFuture,
    vod::{DetailsFailure, VodMessage, VodPort},
};

#[derive(Default)]
pub(crate) struct FakeVodState {
    pub(crate) sort: Sort,
    pub(crate) cancels: usize,
    pub(crate) closed_parental: usize,
    pub(crate) fail_catalog: bool,
    pub(crate) fail_next_catalog: bool,
    pub(crate) fail_trailer_open: bool,
    pub(crate) block_parental: bool,
    pub(crate) trailer: Option<String>,
    pub(crate) opened_trailers: Vec<String>,
    pub(crate) progress_reply: Option<futures_channel::oneshot::Receiver<()>>,
    pub(crate) list_reply: Option<futures_channel::oneshot::Receiver<()>>,
    pub(crate) details_reply: Option<futures_channel::oneshot::Receiver<()>>,
    pub(crate) play_reply: Option<futures_channel::oneshot::Receiver<()>>,
    pub(crate) incarnation_reply: Option<futures_channel::oneshot::Receiver<bool>>,
    pub(crate) retry_details: Option<Details>,
    pub(crate) retry_failure: Option<DetailsFailure>,
    pub(crate) plays: Vec<(Key, bool)>,
    pub(crate) autoplay: bool,
    pub(crate) parental_reply: Option<futures_channel::oneshot::Receiver<bool>>,
    pub(crate) trailer_reply: Option<futures_channel::oneshot::Receiver<()>>,
    pub(crate) cards: Vec<Card>,
}

#[derive(Clone)]
pub(crate) struct FakeVodPort(pub(crate) Rc<RefCell<FakeVodState>>);
impl VodPort for FakeVodPort {
    fn sort_choice(&self) -> Sort {
        self.0.borrow().sort
    }
    fn set_sort_choice(&self, sort: Sort) {
        self.0.borrow_mut().sort = sort;
    }
    fn autoplay_next_episode(&self) -> bool {
        self.0.borrow().autoplay
    }
    fn discovery_cancel(&self) {
        self.0.borrow_mut().cancels += 1;
    }
    fn parental_content_closed(&self) {
        self.0.borrow_mut().closed_parental += 1;
    }
    fn parental_allowed(&self, _key: &Key) -> bool {
        !self.0.borrow().block_parental
    }
    fn parental_explicitly_blocked(&self, _key: &Key) -> bool {
        false
    }
    fn parental_check(&self, _key: Key) -> BoxFuture<bool> {
        let reply = self.0.borrow_mut().parental_reply.take();
        Box::pin(async move {
            match reply {
                Some(reply) => reply.await.unwrap_or(false),
                None => true,
            }
        })
    }
    fn reserve_viewing(&self, _surface: usize, _source: SourceId) -> bool {
        true
    }
    fn queued_progress(&self, query: &ListQuery) -> Option<BoxFuture<()>> {
        if !query.continues_watching() {
            return None;
        }
        let pending = self.0.borrow_mut().progress_reply.take()?;
        Some(Box::pin(async move {
            let _ = pending.await;
        }))
    }
    fn list(&self, query: ListQuery, _await_progress: bool) -> BoxFuture<Result<ListPage, ()>> {
        let mut state = self.0.borrow_mut();
        let fail = state.fail_catalog || std::mem::take(&mut state.fail_next_catalog);
        let (offset, limit, filters) = match query {
            ListQuery::Catalog { offset, .. } => {
                (offset, usize::MAX, Some((Vec::new(), Vec::new())))
            }
            ListQuery::Discovery(query) => (query.offset, query.bounded_limit() as usize, None),
            ListQuery::Around { key, .. } => {
                let rank = state
                    .cards
                    .iter()
                    .position(|card| card.key == key)
                    .unwrap_or(0) as u32;
                (rank - rank % DISCOVERY_PAGE, DISCOVERY_PAGE as usize, None)
            }
            ListQuery::DiscoveryWindow { start, loaded, .. } => {
                (start, loaded.max(DISCOVERY_PAGE) as usize, None)
            }
        };
        let skip = if filters.is_some() {
            0
        } else {
            offset as usize
        };
        let cards = state.cards.iter().skip(skip).take(limit).cloned().collect();
        let more = state.cards.len().saturating_sub(skip) > limit;
        let pending = state.list_reply.take();
        Box::pin(async move {
            if let Some(pending) = pending {
                let _ = pending.await;
            }
            if fail {
                Err(())
            } else {
                Ok(ListPage {
                    page: DiscoveryPage {
                        cards,
                        more,
                        start: offset,
                    },
                    filters,
                })
            }
        })
    }
    fn vod_details(&self, key: Key) -> BoxFuture<Result<Details, DetailsFailure>> {
        let mut state = self.0.borrow_mut();
        let item = state.cards.iter().find(|card| card.key == key).cloned();
        let trailer = state.trailer.clone();
        let pending = state.details_reply.take();
        Box::pin(async move {
            if let Some(pending) = pending {
                let _ = pending.await;
            }
            item.map(|item| Details {
                backdrop: None,
                incarnation: "synthetic".into(),
                item,
                trailer,
                episodes: Vec::new(),
                resume_episode: None,
            })
            .ok_or((
                VodMessage::DetailsUnavailable,
                iptv_core::vod::DetailsRecovery::SelectAgain,
            ))
        })
    }
    fn vod_preview(
        &self,
        key: Key,
        _cancel: iptv_import::CancelToken,
    ) -> BoxFuture<Result<Details, ()>> {
        let details = self.vod_details(key);
        Box::pin(async move { details.await.map_err(|_| ()) })
    }
    fn vod_is_incarnation(
        &self,
        _source: i64,
        _incarnation: String,
    ) -> BoxFuture<Result<bool, ()>> {
        let reply = self.0.borrow_mut().incarnation_reply.take();
        Box::pin(async move {
            match reply {
                Some(reply) => reply.await.map_err(|_| ()),
                None => Ok(true),
            }
        })
    }
    fn vod_retry_details(
        &self,
        _key: Key,
        incarnation: String,
    ) -> BoxFuture<Result<Details, DetailsFailure>> {
        let mut state = self.0.borrow_mut();
        let details = state.retry_details.take();
        let failure = state.retry_failure.take();
        Box::pin(async move {
            details.ok_or_else(|| {
                failure.unwrap_or((
                    VodMessage::DetailsUnavailable,
                    iptv_core::vod::DetailsRecovery::Retry(incarnation),
                ))
            })
        })
    }
    fn vod_play(
        &self,
        details: Details,
        key: Key,
        restart: bool,
    ) -> BoxFuture<Result<(Playing, PlaySource), VodMessage>> {
        let mut state = self.0.borrow_mut();
        state.plays.push((key.clone(), restart));
        let pending = state.play_reply.take();
        Box::pin(async move {
            let Some(pending) = pending else {
                return Err(VodMessage::PlaybackUnavailable);
            };
            pending.await.map_err(|_| VodMessage::PlaybackUnavailable)?;
            let playing = Playing {
                parent: (key.kind == Kind::Episode).then(|| details.item.key.clone()),
                key,
                title: details.item.name.clone(),
                progress: Progress::default(),
                details,
                last_saved_ms: None,
                ended: false,
            };
            Ok((
                playing,
                PlaySource::new("https://example.test/generated.ts"),
            ))
        })
    }
    fn vod_target(&self, key: &Key) -> Target {
        Target::live(key.source, key.id.as_str())
    }
    fn refresh_playlist(&self, _source: SourceId) {}
    fn open_trailer(&self, url: String) -> BoxFuture<bool> {
        let mut state = self.0.borrow_mut();
        let fail = state.fail_trailer_open;
        let reply = state.trailer_reply.take();
        state.opened_trailers.push(url);
        Box::pin(async move {
            if let Some(reply) = reply {
                let _ = reply.await;
            }
            !fail
        })
    }
}

pub(crate) fn card(id: &str) -> Card {
    Card {
        key: Key {
            source: 1,
            kind: Kind::Movie,
            id: id.into(),
        },
        name: format!("Title {id}"),
        source_name: "Generated".into(),
        year: Some(2024),
        rating_x10: None,
        duration_secs: None,
        poster: Some("poster".into()),
        plot: Some("plot".into()),
        categories: Vec::new(),
        progress: Progress::default(),
    }
}
