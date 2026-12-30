//! A list that loads more as the page is scrolled.

use std::sync::Arc;

use fernlight_core::Result;
use fernlight_core::youtube::{YouTubeItem, YouTubePages};
use futures::future::BoxFuture;
use windows_reactor::*;

use crate::cards::{Card, card_grid, youtube_art};
use crate::ui::*;

/// Loads the next part. Nothing means that there is no more.
pub type Loader<T> = Arc<dyn Fn() -> BoxFuture<'static, Result<Option<Vec<T>>>> + Send + Sync>;

pub struct Answer<T> {
    generation: u64,
    result: Result<Option<Vec<T>>>,
}

pub struct Paged<T> {
    loader: Option<Loader<T>>,
    pub items: Vec<T>,
    pub problem: Option<String>,
    more: bool,
    generation: u64,
    busy: Option<Job>,
}

impl<T> Default for Paged<T> {
    fn default() -> Self {
        Self { loader: None, items: Vec::new(), problem: None, more: false, generation: 0, busy: None }
    }
}

impl<T: Clone> Clone for Paged<T> {
    /// Whatever is loading does not come along.
    fn clone(&self) -> Self {
        Self { loader: self.loader.clone(), items: self.items.clone(), problem: self.problem.clone(), more: self.more, generation: self.generation, busy: None }
    }
}

impl<T: Send + 'static> Paged<T> {
    /// Shows another list, or none.
    pub fn open(&mut self, loader: Option<Loader<T>>) {
        *self = Self { more: loader.is_some(), loader, generation: self.generation + 1, ..Default::default() };
    }

    pub fn load<C>(&mut self, context: &ComponentContext<'_, C>, wrap: fn(Answer<T>) -> C::Message)
    where
        C: Component,
        C::Message: Send + 'static,
    {
        if self.busy.is_some() || !self.more {
            return;
        }
        let Some(loader) = self.loader.clone() else { return };
        let generation = self.generation;
        self.problem = None;
        self.busy = Some(work(context, async move { wrap(Answer { generation, result: loader().await }) }));
    }

    pub fn take(&mut self, answer: Answer<T>) {
        // Another list may have been opened meanwhile, which is then loading.
        if answer.generation != self.generation {
            return;
        }
        self.busy = None;
        match answer.result {
            Ok(Some(found)) => self.items.extend(found),
            Ok(None) => self.more = false,
            Err(error) => self.problem = Some(error.message),
        }
    }

    /// More, if the end is near and nothing went wrong.
    pub fn near<C>(&mut self, metrics: &ScrollViewMetrics, context: &ComponentContext<'_, C>, wrap: fn(Answer<T>) -> C::Message)
    where
        C: Component,
        C::Message: Send + 'static,
    {
        if self.problem.is_none() && metrics.viewport_height > 0.0 && nears_end(metrics) {
            self.load(context, wrap);
        }
    }

    pub fn is_open(&self) -> bool {
        self.loader.is_some()
    }

    pub fn is_busy(&self) -> bool {
        self.busy.is_some()
    }

    pub fn is_empty(&self) -> bool {
        !self.more && self.items.is_empty()
    }

    /// Below the cards: that more is coming, or what went wrong.
    pub fn add_state(&self, parts: &mut Parts, empty: &str, again: Callback<()>) {
        parts
            .when(self.is_busy() && self.items.is_empty(), "waiting", || skeleton(Shapes::Grid))
            .when(self.is_busy() && !self.items.is_empty(), "busy", || {
                ProgressRing::new().is_active(true).horizontal_alignment(HorizontalAlignment::Center).into()
            })
            .when(self.is_open() && self.is_empty() && self.problem.is_none() && !empty.is_empty(), "empty", || body(empty).into())
            .with(self.problem.as_ref(), "problem", |text| {
                StackPanel::new()
                    .orientation(Orientation::Horizontal)
                    .spacing(12.0)
                    .children((TextBlock::new().text(text).vertical_alignment(VerticalAlignment::Center), button("Try again", again)))
                    .into()
            });
    }
}

/// The parts of a list at YouTube.
pub fn youtube_loader(pages: YouTubePages) -> Loader<YouTubeItem> {
    let pages = Arc::new(tokio::sync::Mutex::new(pages));
    Arc::new(move || {
        let pages = pages.clone();
        Box::pin(async move { pages.lock().await.next().await })
    })
}

/// Cards of what was found at YouTube.
pub fn youtube_grid(items: &[YouTubeItem], look: &Look) -> View {
    let width = items.iter().map(|i| youtube_art(i, look).0.0).fold(0.0, f64::max) + 12.0;
    let keys = items.iter().enumerate().map(|(at, i)| format!("{at} {}", i.id())).collect();
    card_grid(items.iter().map(|i| Card::YouTube(i.clone()).view()).collect(), keys, width, look.inner())
}
