use futures_channel::oneshot;
use std::sync::{Mutex, mpsc};

type Response = mpsc::Sender<(String, oneshot::Sender<()>)>;
static NEXT: Mutex<Option<Response>> = Mutex::new(None);

/// Acknowledge capture of the next Record key and hold its delivery off
/// the input path so focus can move while the request is in flight.
pub fn hold_record_delivery() -> mpsc::Receiver<(String, oneshot::Sender<()>)> {
    let (tx, rx) = mpsc::channel();
    *NEXT.lock().unwrap() = Some(tx);
    rx
}

pub(crate) fn capture(channel: &str) -> Option<oneshot::Receiver<()>> {
    let sender = NEXT.lock().unwrap().take()?;
    let (tx, rx) = oneshot::channel();
    sender.send((channel.into(), tx)).ok()?;
    Some(rx)
}
