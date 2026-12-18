//! Optional engine plugged in by the binary. Absent until `install_host`.

use std::future::Future;
use std::pin::Pin;

use keel_proto::RpcRequest;
use tokio::sync::mpsc;

/// Push half of one connection. Stream items are JSON envelopes with no `id`.
#[derive(Clone)]
pub struct Outbound {
    tx: mpsc::UnboundedSender<String>,
}

impl Outbound {
    pub fn pair() -> (Self, mpsc::UnboundedReceiver<String>) {
        let (tx, rx) = mpsc::unbounded_channel();
        (Self { tx }, rx)
    }

    pub fn push(&self, json: &str) {
        let _ = self.tx.send(json.to_string());
    }

    /// The connection that owned this stream has gone.
    pub fn is_closed(&self) -> bool {
        self.tx.is_closed()
    }

    pub fn same_connection(&self, other: &Self) -> bool {
        self.tx.same_channel(&other.tx)
    }
}

/// A reply produced by a bounded asynchronous host operation, so a long image
/// conversion never blocks another request on the same client connection.
pub type DeferredReply = Pin<Box<dyn Future<Output = String> + Send>>;

/// Methods the engine owns. `hello` stays in the RPC crate.
pub trait EngineHost: Send + Sync {
    fn live_runs(&self) -> u64;
    fn last_watchdog(&self) -> Option<String>;

    /// `None` leaves the method unknown. `Some` is the full JSON envelope.
    fn handle(&self, request: &RpcRequest, outbound: &Outbound) -> Option<String>;

    /// Checked after authentication; a deferred reply has exactly the same
    /// response envelope and request ID as a synchronous one.
    fn handle_deferred(&self, _request: &RpcRequest) -> Option<DeferredReply> { None }

    /// Runs on the engine runtime until the host is dropped.
    fn supervise(&self) -> Pin<Box<dyn Future<Output = ()> + Send>>;
}
