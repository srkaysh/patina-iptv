//! Live runtime adapter for [`VodPort`].
//!
//! Holds only `Rc<Runtime>` — no `Ui`, no ambient calls, and no sibling
//! feature imports.

use std::rc::Rc;

use iptv_core::parental::Target;
use iptv_core::playback::PlaySource;
use iptv_core::vod::{Details, Key, Playing, Sort};
use iptv_runtime::Runtime;
use iptv_runtime::model::{EMBY_SIGN_IN, EMBY_UNREACHABLE, SourceId};
use iptv_runtime::model::{VodListPage as ListPage, VodListQuery as ListQuery};

use crate::stores::ports::BoxFuture;
use crate::stores::vod::{DetailsFailure, VodMessage, VodPort};

fn message(error: &iptv_runtime::Error, fallback: VodMessage) -> VodMessage {
    match error.unavailable_reason() {
        Some(EMBY_SIGN_IN) => VodMessage::EmbySignIn,
        Some(EMBY_UNREACHABLE) => VodMessage::EmbyUnreachable,
        _ => fallback,
    }
}

pub(crate) struct LiveVodPort {
    runtime: Rc<Runtime>,
}

impl LiveVodPort {
    pub(crate) fn new(runtime: Rc<Runtime>) -> Self {
        Self { runtime }
    }
}

fn sort_of(choice: &str) -> Sort {
    match choice {
        "year" => Sort::Year,
        "rating" => Sort::Rating,
        "date_added" => Sort::Newest,
        _ => Sort::Name,
    }
}

fn choice_of(sort: Sort) -> &'static str {
    match sort {
        Sort::Name => "name",
        Sort::Newest => "date_added",
        Sort::Year => "year",
        Sort::Rating => "rating",
    }
}

impl VodPort for LiveVodPort {
    fn sort_choice(&self) -> Sort {
        let choice = self.runtime.settings().choice(
            iptv_settings::keys::VOD_SORT,
            &iptv_settings::Target::Global,
        );
        sort_of(choice)
    }

    fn set_sort_choice(&self, sort: Sort) {
        if let Err(error) = self.runtime.set_setting(
            iptv_settings::keys::VOD_SORT.as_str(),
            iptv_settings::Value::choice(choice_of(sort)),
        ) {
            log::warn!("iptv vod: the catalog order was not kept: {error}");
        }
    }

    fn autoplay_next_episode(&self) -> bool {
        self.runtime.settings().bool(
            iptv_settings::keys::VOD_AUTOPLAY_NEXT_EPISODE,
            &iptv_settings::Target::Global,
        )
    }

    fn discovery_cancel(&self) {
        self.runtime.vod_discovery_cancel();
    }

    fn parental_content_closed(&self) {
        self.runtime.parental_content_closed();
    }

    fn parental_allowed(&self, key: &Key) -> bool {
        self.runtime.parental_allowed(&Runtime::vod_target(key))
    }

    fn parental_explicitly_blocked(&self, key: &Key) -> bool {
        self.runtime
            .parental_explicitly_blocked(&Runtime::vod_target(key))
    }

    fn parental_check(&self, key: Key) -> BoxFuture<bool> {
        let runtime = Rc::clone(&self.runtime);
        Box::pin(async move {
            runtime
                .parental_check(&Runtime::vod_target(&key))
                .await
                .is_ok()
        })
    }

    fn reserve_viewing(&self, surface: usize, source: SourceId) -> bool {
        self.runtime.reserve_viewing(surface, source)
    }

    fn queued_progress(&self, query: &ListQuery) -> Option<BoxFuture<()>> {
        let saved = self.runtime.vod_queued_progress(query)?;
        Some(Box::pin(saved))
    }

    fn list(&self, query: ListQuery, await_progress: bool) -> BoxFuture<Result<ListPage, ()>> {
        let runtime = Rc::clone(&self.runtime);
        Box::pin(async move {
            runtime
                .vod_list(query, await_progress)
                .await
                .map_err(|_| ())
        })
    }

    fn vod_details(&self, key: Key) -> BoxFuture<Result<Details, DetailsFailure>> {
        let runtime = Rc::clone(&self.runtime);
        Box::pin(async move {
            runtime
                .vod_details_attempt(key, None)
                .await
                .map_err(|(error, incarnation)| {
                    (message(&error, VodMessage::DetailsUnavailable), incarnation)
                })
        })
    }

    fn vod_preview(
        &self,
        key: Key,
        cancel: iptv_import::CancelToken,
    ) -> BoxFuture<Result<Details, ()>> {
        let runtime = Rc::clone(&self.runtime);
        Box::pin(async move { runtime.vod_preview(key, cancel).await.map_err(|_| ()) })
    }

    fn vod_is_incarnation(&self, source: i64, incarnation: String) -> BoxFuture<Result<bool, ()>> {
        let runtime = Rc::clone(&self.runtime);
        Box::pin(async move {
            runtime
                .vod_is_incarnation(source, incarnation)
                .await
                .map_err(|_| ())
        })
    }

    fn vod_retry_details(
        &self,
        key: Key,
        incarnation: String,
    ) -> BoxFuture<Result<Details, DetailsFailure>> {
        let runtime = Rc::clone(&self.runtime);
        Box::pin(async move {
            runtime
                .vod_details_attempt(key, Some(incarnation))
                .await
                .map_err(|(error, recovery)| {
                    (message(&error, VodMessage::DetailsUnavailable), recovery)
                })
        })
    }

    fn vod_play(
        &self,
        details: Details,
        key: Key,
        restart: bool,
    ) -> BoxFuture<Result<(Playing, PlaySource), VodMessage>> {
        let runtime = Rc::clone(&self.runtime);
        Box::pin(async move {
            runtime
                .vod_play(details, key, restart)
                .await
                .map_err(|error| message(&error, VodMessage::PlaybackUnavailable))
        })
    }

    fn vod_target(&self, key: &Key) -> Target {
        Runtime::vod_target(key)
    }

    fn refresh_playlist(&self, source: SourceId) {
        iptv_runtime::data::refresh(&self.runtime, source);
    }

    fn open_trailer(&self, url: String) -> BoxFuture<bool> {
        Box::pin(nsh_core::prelude::open_url(url))
    }
}
