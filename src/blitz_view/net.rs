//! Network and navigation providers: cached resource fetching and link clicks.

use blitz_traits::navigation::{NavigationOptions, NavigationProvider};
use blitz_traits::net::{Bytes, NetHandler, NetProvider, Request};
use std::collections::HashMap;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicU64, Ordering},
};

/// Shared in-memory cache of fetched remote `http(s)` email resources (images,
/// stylesheets) so rebuilding the Blitz DOM (e.g. for Find in Thread highlights
/// or reopening a thread) replays cached bytes synchronously with zero network
/// refetch and zero missing-image flicker.
pub(super) type NetResourceCache = Arc<Mutex<HashMap<String, (String, Bytes)>>>;

const MAX_NET_CACHE_ENTRIES: usize = 256;

/// Wraps a `NetHandler` to record fetched remote bytes in the shared in-memory
/// cache before forwarding to Blitz.
struct CachingNetHandler {
    request_url: String,
    cache: NetResourceCache,
    inner: Box<dyn NetHandler>,
}

impl NetHandler for CachingNetHandler {
    fn bytes(self: Box<Self>, resolved_url: String, bytes: Bytes) {
        if let Ok(mut map) = self.cache.lock() {
            if map.len() >= MAX_NET_CACHE_ENTRIES && !map.contains_key(&self.request_url) {
                map.clear();
            }
            map.insert(self.request_url, (resolved_url.clone(), bytes.clone()));
        }
        self.inner.bytes(resolved_url, bytes);
    }

    fn error(self: Box<Self>, url: String, error: String) {
        self.inner.error(url, error);
    }
}

/// Network provider for Blitz that always permits inline `data:` URIs (used for
/// `cid:` email attachments), replays cached `http(s)` resources synchronously,
/// and gates live `http:`/`https:` requests on the user's remote-image toggle.
pub(super) struct EmailNetProvider {
    inner: blitz_net::Provider,
    allow_remote: bool,
    cache: NetResourceCache,
    /// Bumped when a resource arrives, so the view repaints.
    net_version: Arc<AtomicU64>,
}

impl EmailNetProvider {
    pub(super) fn new(
        allow_remote: bool,
        net_version: Arc<AtomicU64>,
        cache: NetResourceCache,
    ) -> Self {
        let bump = net_version.clone();
        let waker = Arc::new(move |_doc_id: usize| {
            bump.fetch_add(1, Ordering::Release);
        });
        Self {
            inner: blitz_net::Provider::new(Some(waker)),
            allow_remote,
            cache,
            net_version,
        }
    }
}

impl NetProvider for EmailNetProvider {
    fn fetch(&self, doc_id: usize, request: Request, handler: Box<dyn NetHandler>) {
        let scheme = request.url.scheme();
        if scheme == "data" {
            self.inner.fetch(doc_id, request, handler);
        } else if self.allow_remote && (scheme == "http" || scheme == "https") {
            let key = request.url.to_string();
            let cached = self
                .cache
                .lock()
                .ok()
                .and_then(|map| map.get(&key).cloned());
            if let Some((resolved_url, bytes)) = cached {
                handler.bytes(resolved_url, bytes);
                // Fetches can start mid-layout (a background image once the
                // stylesheets are in): a replay there has to ask for the
                // repaint a download would.
                self.net_version.fetch_add(1, Ordering::Release);
            } else {
                let wrapped = Box::new(CachingNetHandler {
                    request_url: key,
                    cache: self.cache.clone(),
                    inner: handler,
                });
                self.inner.fetch(doc_id, request, wrapped);
            }
        } else {
            let url = request.url.to_string();
            handler.error(url, "remote resource blocked by email viewer".to_string());
        }
    }
}

/// Captures link clicks from Blitz so GPUI can open external links in the
/// system browser or scroll to in-page `#fragment` anchors.
pub(super) struct EmailNavigationProvider {
    pub(super) pending: Arc<Mutex<Vec<String>>>,
}

impl NavigationProvider for EmailNavigationProvider {
    fn navigate_to(&self, options: NavigationOptions) {
        if let Ok(mut queue) = self.pending.lock() {
            queue.push(options.url.to_string());
        }
    }
}
