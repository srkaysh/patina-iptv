//! The ledger of work in flight (`iptv_import::work_ledger`) around the
//! network client: a request holds a token from the call until its result
//! has been delivered, not until the first bytes arrive.
//!
//! The ledger is process-wide and these tests share the process, so each
//! test counts only the tokens started on its own line.

use iptv_import::{BodyStream, work_ledger};
use iptv_net::NetClient;
use iptv_providers::HttpRequest;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::oneshot;

/// A client that outlives the test, so a spawned request can borrow it.
fn client() -> &'static NetClient {
    Box::leak(Box::new(NetClient::with_defaults().unwrap()))
}

fn held(operation: &str, line: u32) -> usize {
    let name = format!("{operation}@crates/iptv-net/tests/it/work_ledger.rs:{line}");
    work_ledger::held_names()
        .iter()
        .filter(|(held, _)| *held == name)
        .map(|(_, count)| *count)
        .sum()
}

/// A server that sends a response head and half its body, then waits for
/// `finish` before it sends the rest. It reports each step.
async fn paused_server(
    finish: oneshot::Receiver<()>,
) -> (std::net::SocketAddr, oneshot::Receiver<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let (half_sent, reached) = oneshot::channel();
    tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut request = [0; 1024];
        let _ = stream.read(&mut request).await;
        stream
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 9\r\n\r\nsynt")
            .await
            .unwrap();
        stream.flush().await.unwrap();
        let _ = half_sent.send(());
        let _ = finish.await;
        let _ = stream.write_all(b"hetic").await;
        let _ = stream.shutdown().await;
    });
    (address, reached)
}

#[tokio::test]
async fn a_request_holds_its_token_until_its_whole_body_is_delivered() {
    let (finish, wait) = oneshot::channel();
    let (address, half_sent) = paused_server(wait).await;
    let net = client();
    let line = line!() + 1;
    let request = net.fetch(HttpRequest::get(format!("http://{address}/synthetic")));
    assert_eq!(
        held("net.fetch", line),
        1,
        "held from the call, before any I/O"
    );
    let pending = tokio::spawn(request);
    half_sent.await.unwrap();
    assert_eq!(held("net.fetch", line), 1, "the body is not all here");
    finish.send(()).unwrap();
    let response = pending.await.unwrap().unwrap();
    assert_eq!(response.status, 200);
    assert_eq!(held("net.fetch", line), 0, "delivered");
}

#[tokio::test]
async fn a_request_that_is_dropped_before_it_starts_or_midway_releases_its_token() {
    let net = client();
    let line = line!() + 1;
    let never_polled = net.fetch(HttpRequest::get("http://127.0.0.1:9/synthetic"));
    assert_eq!(held("net.fetch", line), 1);
    drop(never_polled);
    assert_eq!(held("net.fetch", line), 0);

    let (finish, wait) = oneshot::channel();
    let (address, half_sent) = paused_server(wait).await;
    let line = line!() + 1;
    let started = tokio::spawn(net.fetch(HttpRequest::get(format!("http://{address}/synthetic"))));
    half_sent.await.unwrap();
    started.abort();
    let _ = started.await;
    assert_eq!(held("net.fetch", line), 0);
    drop(finish);
}

#[tokio::test]
async fn a_streamed_request_holds_its_token_until_the_response_head_is_delivered() {
    let (finish, wait) = oneshot::channel();
    let (address, _half_sent) = paused_server(wait).await;
    let net = client();
    let line = line!() + 1;
    let request = net.fetch_stream(HttpRequest::get(format!("http://{address}/synthetic")));
    assert_eq!(held("net.fetch_stream", line), 1);
    let mut response = request.await.unwrap();
    // The head is delivered; the body is the caller's to read, and a stream
    // read for as long as the caller likes is not work in flight.
    assert_eq!(held("net.fetch_stream", line), 0);
    finish.send(()).unwrap();
    let mut body = Vec::new();
    while let Some(chunk) = response.body.next_chunk().await.unwrap() {
        body.extend_from_slice(&chunk);
    }
    assert_eq!(body, b"synthetic");
}

#[tokio::test]
async fn a_long_lived_request_opts_out_by_name_and_holds_nothing() {
    let (finish, wait) = oneshot::channel();
    let (address, _half_sent) = paused_server(wait).await;
    let net = client();
    let line = line!() + 2;
    let request = work_ledger::long_lived("test.net_stream", || {
        net.fetch(HttpRequest::get(format!("http://{address}/synthetic")))
    });
    assert_eq!(held("net.fetch", line), 0);
    assert!(
        work_ledger::opted_out()
            .iter()
            .any(|(name, _)| *name == "test.net_stream")
    );
    finish.send(()).unwrap();
    assert_eq!(request.await.unwrap().status, 200);
}
