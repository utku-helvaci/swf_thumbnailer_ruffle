//! Keeps the movie away from the network and the file system.
//!
//! Thumbnailers run on whatever lands in a folder, unasked, so a movie must not
//! be able to read local files (or `/dev/zero`), phone home or open sockets.
//! Ruffle's `NullNavigatorBackend` still serves `file://` and relative URLs
//! from disk, so every request is failed here instead, the way a network error
//! would fail it: movies already know how to handle that.

use std::time::Duration;

use async_channel::{Receiver, Sender};
use ruffle_core::backend::navigator::{
    ErrorResponse, NavigationMethod, NavigatorBackend, NullNavigatorBackend, NullSpawner,
    OwnedFuture, Request, SuccessResponse,
};
use ruffle_core::indexmap::IndexMap;
use ruffle_core::loader::Error;
use ruffle_core::socket::{ConnectionState, SocketAction, SocketHandle};
use url::{ParseError, Url};

pub struct OfflineNavigator {
    spawner: NullSpawner,
    /// Only used to resolve relative URLs, never to fetch anything.
    resolver: NullNavigatorBackend,
}

impl OfflineNavigator {
    pub fn new(spawner: NullSpawner) -> Self {
        Self {
            spawner,
            resolver: NullNavigatorBackend::new(),
        }
    }
}

impl NavigatorBackend for OfflineNavigator {
    fn navigate_to_url(
        &self,
        _url: &str,
        _target: &str,
        _vars_method: Option<(NavigationMethod, IndexMap<String, String>)>,
    ) {
    }

    fn fetch(&self, request: Request) -> OwnedFuture<Box<dyn SuccessResponse>, ErrorResponse> {
        let url = request.url().to_owned();
        Box::pin(async move {
            Err(ErrorResponse {
                url,
                error: Error::FetchError(
                    "network and file access are disabled while thumbnailing".to_owned(),
                ),
            })
        })
    }

    fn resolve_url(&self, url: &str) -> Result<Url, ParseError> {
        self.resolver.resolve_url(url)
    }

    fn spawn_future(&mut self, future: OwnedFuture<(), Error>) {
        self.spawner.spawn_local(future);
    }

    fn pre_process_url(&self, url: Url) -> Url {
        url
    }

    fn connect_socket(
        &mut self,
        _host: String,
        _port: u16,
        _timeout: Duration,
        handle: SocketHandle,
        _receiver: Receiver<Vec<u8>>,
        sender: Sender<SocketAction>,
    ) {
        let _ = sender.try_send(SocketAction::Connect(handle, ConnectionState::Failed));
    }
}
