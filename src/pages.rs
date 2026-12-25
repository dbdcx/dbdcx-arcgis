//! Asks for the pages of an answer, some ahead: those of a list, or by offset until one is not full.

use std::future::Future;
use std::pin::Pin;

use dbdcx::Error;
use dbdcx::functions::HostContext;
use futures::StreamExt;
use futures::stream::FuturesOrdered;

use crate::http::{self, Url};

/// Requests at a time, at most. Their responses are in memory.
const READ_AHEAD: usize = 4;
/// The parameter for the page
const PAGE: &str = "resultOffset";

/// The requests of a call.
pub enum Requests {
    /// These, which do not depend on each other
    List(std::vec::IntoIter<Url>),
    /// Pages of this size
    Paged(Url, u64),
}

type Response = Pin<Box<dyn Future<Output = Result<Vec<u8>, Error>>>>;

/// Returns the pages in their order. The first request is sent alone, then 2 and 4 at a time, so a LIMIT that the first
/// page meets costs one request.
pub struct Pages {
    host: HostContext,
    requests: Requests,
    pending: FuturesOrdered<Response>,
    /// The records before the next page to ask for
    next: u64,
    /// The records before the next page to return
    current: u64,
    ended: bool,
    depth: usize,
}

impl Pages {
    pub fn new(host: HostContext, requests: Requests) -> Self {
        Self {
            host,
            requests,
            pending: FuturesOrdered::new(),
            next: 0,
            current: 0,
            ended: false,
            depth: 1,
        }
    }

    fn next_url(&mut self) -> Option<Url> {
        match &mut self.requests {
            Requests::List(urls) => urls.next(),
            Requests::Paged(_, _) if self.ended => None,
            Requests::Paged(url, size) => {
                let page = url.clone().with(PAGE, self.next);
                self.next += *size;
                Some(page)
            }
        }
    }

    /// The next page; None at the end. After it, [`Self::count`] says what was in it.
    pub async fn next(&mut self) -> Result<Option<Vec<u8>>, Error> {
        while self.pending.len() < self.depth
            && let Some(url) = self.next_url()
        {
            let host = self.host;
            self.pending
                .push_back(Box::pin(async move { http::get(host, &url.0).await }));
        }
        self.depth = (self.depth * 2).min(READ_AHEAD);
        self.pending.next().await.transpose()
    }

    /// Says how many records the last page had, and whether the server said that there are more. A page that is not full
    /// is the last one, unless the server says otherwise: some return fewer records than they were asked for.
    pub fn count(&mut self, records: u64, more: bool) {
        let Requests::Paged(_, size) = self.requests else {
            return;
        };
        self.current += records;
        if records == 0 || (records < size && !more) {
            self.ended = true;
            // The pages that were read ahead are behind the end, also if they are errors
            self.pending = FuturesOrdered::new();
        } else if records != size {
            self.pending = FuturesOrdered::new();
            self.next = self.current;
        }
    }
}
