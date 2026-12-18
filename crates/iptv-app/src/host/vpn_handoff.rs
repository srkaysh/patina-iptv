//! Ephemeral local-Wi-Fi HTTP handoff for sending a VPN link or config file
//! from any phone or tablet browser to this device (TV or desktop).
//!
//! Security properties:
//! - Binds only while the "Set up from phone" screen is open.
//! - Uses a fresh 128-bit URL token per session (`/s/<token>`). The phone can
//!   resubmit with it until the session closes or expires, so a mistyped link
//!   can be corrected; nothing is saved without confirmation on this device.
//! - Plain HTTP on the local network: the token and the submitted config are
//!   visible to anyone sniffing that Wi-Fi.
//! - Expires automatically after 5 minutes (extendable by the user on screen).
//! - Never writes anything on its own; every submission is validated and
//!   explicitly confirmed on the receiving device.

use iptv_runtime::Runtime;
use zeroize::Zeroizing;

#[cfg(any(
    target_os = "android",
    target_os = "linux",
    target_os = "macos",
    windows
))]
use std::time::Duration;

#[cfg(any(
    target_os = "android",
    target_os = "linux",
    target_os = "macos",
    windows
))]
pub(crate) const SESSION_TTL: Duration = Duration::from_secs(300);

/// An incoming payload submitted from the phone browser, paired with a
/// one-shot channel to report validation success or a plain-English error back
/// to the phone page.
pub(crate) struct IncomingSubmission {
    pub payload: Zeroizing<Vec<u8>>,
    reply: Option<futures_channel::oneshot::Sender<Result<(), String>>>,
}

impl IncomingSubmission {
    pub(crate) fn respond(mut self, result: Result<(), String>) {
        if let Some(tx) = self.reply.take() {
            let _ = tx.send(result);
        }
    }
}

/// Active local-Wi-Fi setup session. Dropping this handle closes the listener.
pub(crate) struct HandoffSession {
    pub short_url: String,
    pub qr_svg: String,
    #[cfg(any(
        target_os = "android",
        target_os = "linux",
        target_os = "macos",
        windows
    ))]
    extend_tx: tokio::sync::mpsc::UnboundedSender<()>,
    #[cfg(any(
        target_os = "android",
        target_os = "linux",
        target_os = "macos",
        windows
    ))]
    _cancel_tx: tokio::sync::oneshot::Sender<()>,
    pub incoming: futures_channel::mpsc::UnboundedReceiver<IncomingSubmission>,
    pub expired: futures_channel::oneshot::Receiver<()>,
}

impl HandoffSession {
    pub(crate) fn extend(&self) {
        #[cfg(any(
            target_os = "android",
            target_os = "linux",
            target_os = "macos",
            windows
        ))]
        let _ = self.extend_tx.send(());
    }
}

#[cfg(test)]
impl HandoffSession {
    /// A session fed by the test instead of a LAN listener.
    pub(crate) fn for_test(
        incoming: futures_channel::mpsc::UnboundedReceiver<IncomingSubmission>,
        expired: futures_channel::oneshot::Receiver<()>,
    ) -> Self {
        Self {
            short_url: "http://192.0.2.1:8080/s/test".to_owned(),
            qr_svg: String::new(),
            #[cfg(any(
                target_os = "android",
                target_os = "linux",
                target_os = "macos",
                windows
            ))]
            extend_tx: tokio::sync::mpsc::unbounded_channel().0,
            #[cfg(any(
                target_os = "android",
                target_os = "linux",
                target_os = "macos",
                windows
            ))]
            _cancel_tx: tokio::sync::oneshot::channel().0,
            incoming,
            expired,
        }
    }
}

#[cfg(test)]
impl IncomingSubmission {
    /// A phone submission and the receiver for the reply the phone would see.
    pub(crate) fn for_test(
        payload: &[u8],
    ) -> (Self, futures_channel::oneshot::Receiver<Result<(), String>>) {
        let (tx, rx) = futures_channel::oneshot::channel();
        (
            Self {
                payload: Zeroizing::new(payload.to_vec()),
                reply: Some(tx),
            },
            rx,
        )
    }
}

#[cfg(any(
    target_os = "android",
    target_os = "linux",
    target_os = "macos",
    windows
))]
pub(crate) async fn start(runtime: &Runtime) -> Option<HandoffSession> {
    use std::sync::Arc;
    use tokio::net::TcpListener;
    use tokio::sync::Semaphore;

    if runtime.check_setting_write("general.vpn_profile").is_err() {
        return None;
    }

    let mut token_bytes = [0u8; 16];
    getrandom::fill(&mut token_bytes).ok()?;
    let token: String = token_bytes.iter().map(|b| format!("{b:02x}")).collect();
    let expected_path = format!("/s/{token}");

    let (bound_tx, bound_rx) = futures_channel::oneshot::channel();
    let (incoming_tx, incoming_rx) = futures_channel::mpsc::unbounded::<IncomingSubmission>();
    let (expired_tx, expired_rx) = futures_channel::oneshot::channel();
    let (extend_tx, mut extend_rx) = tokio::sync::mpsc::unbounded_channel::<()>();
    let (cancel_tx, mut cancel_rx) = tokio::sync::oneshot::channel::<()>();

    let path_for_server = expected_path.clone();
    drop(runtime.spawn_network(async move {
        // Without a LAN address the phone cannot reach this device; a
        // localhost QR code would only send it to itself.
        let Some(ip) = local_lan_ipv4() else {
            let _ = bound_tx.send(None);
            return;
        };
        let Ok(listener) = TcpListener::bind((ip, 0)).await else {
            let _ = bound_tx.send(None);
            return;
        };
        let Ok(addr) = listener.local_addr() else {
            let _ = bound_tx.send(None);
            return;
        };
        let expected_host = format!("{ip}:{}", addr.port());
        let _ = bound_tx.send(Some((ip, addr.port())));

        let limit = Arc::new(Semaphore::new(8));
        let mut deadline = tokio::time::Instant::now() + SESSION_TTL;
        loop {
            let sleep = tokio::time::sleep_until(deadline);
            tokio::pin!(sleep);
            tokio::select! {
                _ = &mut cancel_rx => break,
                _ = &mut sleep => {
                    let _ = expired_tx.send(());
                    break;
                }
                msg = extend_rx.recv() => {
                    match msg {
                        Some(()) => deadline = tokio::time::Instant::now() + SESSION_TTL,
                        None => break,
                    }
                }
                accepted = listener.accept() => {
                    let Ok((mut stream, _peer)) = accepted else { continue };
                    let Ok(permit) = limit.clone().try_acquire_owned() else {
                        continue;
                    };
                    let expected = path_for_server.clone();
                    let host = expected_host.clone();
                    let tx = incoming_tx.clone();
                    tokio::spawn(async move {
                        let _permit = permit;
                        let _ = tokio::time::timeout(
                            Duration::from_secs(30),
                            handle_connection(&mut stream, &expected, &host, &tx),
                        )
                        .await;
                    });
                }
            }
        }
    }));

    let (ip, port) = bound_rx.await.ok()??;
    // Show the whole address: the server answers only the token path, so a
    // bare `http://ip:port` typed by hand would get "Not found".
    let url = format!("http://{ip}:{port}{expected_path}");
    let qr_svg = iptv_sync::qr::encode_qr_svg(&url).ok()?;
    Some(HandoffSession {
        short_url: url,
        qr_svg,
        extend_tx,
        _cancel_tx: cancel_tx,
        incoming: incoming_rx,
        expired: expired_rx,
    })
}

#[cfg(not(any(
    target_os = "android",
    target_os = "linux",
    target_os = "macos",
    windows
)))]
pub(crate) async fn start(_runtime: &Runtime) -> Option<HandoffSession> {
    None
}

#[cfg(any(
    target_os = "android",
    target_os = "linux",
    target_os = "macos",
    windows
))]
fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

#[cfg(any(
    target_os = "android",
    target_os = "linux",
    target_os = "macos",
    windows
))]
fn local_lan_ipv4() -> Option<std::net::Ipv4Addr> {
    let sock = std::net::UdpSocket::bind(("0.0.0.0", 0)).ok()?;
    // RFC 5737 TEST-NET-1: asks the OS routing table for the default outbound
    // LAN interface without sending any packet.
    sock.connect(("192.0.2.1", 80)).ok()?;
    match sock.local_addr().ok()?.ip() {
        std::net::IpAddr::V4(v4) if !v4.is_loopback() => Some(v4),
        _ => None,
    }
}

#[cfg(any(
    target_os = "android",
    target_os = "linux",
    target_os = "macos",
    windows
))]
async fn handle_connection(
    stream: &mut tokio::net::TcpStream,
    expected_path: &str,
    expected_host: &str,
    incoming_tx: &futures_channel::mpsc::UnboundedSender<IncomingSubmission>,
) {
    use iptv_net::subscription::MAX_FEED;
    use tokio::io::AsyncReadExt;

    let mut head = Vec::with_capacity(2048);
    let mut buf = [0u8; 2048];
    let header_end = loop {
        let Ok(n) = stream.read(&mut buf).await else {
            return;
        };
        if n == 0 {
            return;
        }
        head.extend_from_slice(&buf[..n]);
        if let Some(pos) = head.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos + 4;
        }
        if head.len() > 8192 {
            let _ = write_response(
                stream,
                "431 Request Header Fields Too Large",
                "text/plain",
                b"Too large",
            )
            .await;
            return;
        }
    };

    let header_text = String::from_utf8_lossy(&head[..header_end]);
    let mut lines = header_text.lines();
    let Some(req_line) = lines.next() else {
        return;
    };
    let mut parts = req_line.split_whitespace();
    let (Some(method), Some(path)) = (parts.next(), parts.next()) else {
        return;
    };
    let headers: Vec<&str> = lines.collect();
    let host_ok = headers.iter().any(|line| {
        line.split_once(':')
            .is_some_and(|(k, v)| k.eq_ignore_ascii_case("host") && v.trim() == expected_host)
    });
    if !host_ok || !ct_eq(path.as_bytes(), expected_path.as_bytes()) {
        let _ = write_response(
            stream,
            "404 Not Found",
            "text/plain; charset=utf-8",
            b"Not found",
        )
        .await;
        return;
    }

    match method {
        "GET" => {
            let _ = write_response(
                stream,
                "200 OK",
                "text/html; charset=utf-8",
                SETUP_HTML.as_bytes(),
            )
            .await;
        }
        "POST" => {
            let content_len = headers
                .iter()
                .find_map(|line| {
                    let (k, v) = line.split_once(':')?;
                    k.eq_ignore_ascii_case("content-length")
                        .then(|| v.trim().parse::<usize>().ok())
                        .flatten()
                })
                .unwrap_or(0);
            if content_len == 0 || content_len > MAX_FEED {
                let _ = write_response(
                    stream,
                    "422 Unprocessable Entity",
                    "text/plain; charset=utf-8",
                    b"Paste a VPN link or choose a config file (up to 1 MiB).",
                )
                .await;
                return;
            }
            let mut body = Zeroizing::new(Vec::with_capacity(content_len));
            let initial = &head[header_end..];
            body.extend_from_slice(&initial[..initial.len().min(content_len)]);
            while body.len() < content_len {
                let Ok(n) = stream.read(&mut buf).await else {
                    return;
                };
                if n == 0 {
                    let _ = write_response(
                        stream,
                        "400 Bad Request",
                        "text/plain; charset=utf-8",
                        b"Incomplete upload. Try again.",
                    )
                    .await;
                    return;
                }
                let need = (content_len - body.len()).min(n);
                body.extend_from_slice(&buf[..need]);
            }
            let (reply_tx, reply_rx) = futures_channel::oneshot::channel();
            if incoming_tx
                .unbounded_send(IncomingSubmission {
                    payload: body,
                    reply: Some(reply_tx),
                })
                .is_err()
            {
                let _ = write_response(
                    stream,
                    "410 Gone",
                    "text/plain; charset=utf-8",
                    b"This code expired. Choose Show new code on your TV.",
                )
                .await;
                return;
            }
            match reply_rx.await {
                Ok(Ok(())) => {
                    let _ = write_response(
                        stream,
                        "200 OK",
                        "text/plain; charset=utf-8",
                        b"Sent! Finish setup on your TV.",
                    )
                    .await;
                }
                Ok(Err(msg)) => {
                    let _ = write_response(
                        stream,
                        "422 Unprocessable Entity",
                        "text/plain; charset=utf-8",
                        msg.as_bytes(),
                    )
                    .await;
                }
                Err(_) => {
                    let _ = write_response(
                        stream,
                        "410 Gone",
                        "text/plain; charset=utf-8",
                        b"Setup was closed on the TV.",
                    )
                    .await;
                }
            }
        }
        _ => {
            let _ = write_response(
                stream,
                "405 Method Not Allowed",
                "text/plain",
                b"Method not allowed",
            )
            .await;
        }
    }
}

#[cfg(any(
    target_os = "android",
    target_os = "linux",
    target_os = "macos",
    windows
))]
async fn write_response(
    stream: &mut tokio::net::TcpStream,
    status: &str,
    content_type: &str,
    body: &[u8],
) -> std::io::Result<()> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut response = Vec::with_capacity(body.len() + 256);
    for part in [
        b"HTTP/1.1 ".as_slice(),
        status.as_bytes(),
        b"\r\nContent-Type: ",
        content_type.as_bytes(),
        b"\r\nContent-Length: ",
        body.len().to_string().as_bytes(),
        b"\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nX-Frame-Options: DENY\r\nConnection: close\r\n\r\n",
        body,
    ] {
        response.extend_from_slice(part);
    }
    stream.write_all(&response).await?;
    stream.shutdown().await?;
    // Closing a socket that still holds unread request bytes makes macOS and
    // Windows reset the connection and discard the reply the peer has not
    // read yet. Take what the peer already sent so the reply is delivered.
    let mut unread = 0;
    // What a rejected POST left unread may be part of a profile: wipe it.
    let mut sink = Zeroizing::new([0u8; 2048]);
    let _ = tokio::time::timeout(Duration::from_secs(2), async {
        while unread < 64 * 1024 {
            match stream.read(&mut sink[..]).await {
                Ok(0) | Err(_) => break,
                Ok(n) => unread += n,
            }
        }
    })
    .await;
    Ok(())
}

#[cfg(any(
    target_os = "android",
    target_os = "linux",
    target_os = "macos",
    windows
))]
const SETUP_HTML: &str = include_str!("vpn_handoff.html");

#[cfg(all(
    test,
    any(
        target_os = "android",
        target_os = "linux",
        target_os = "macos",
        windows
    )
))]
mod tests {
    use super::*;
    use futures_util::StreamExt;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{TcpListener, TcpStream};

    async fn exchange(
        expected_path: &str,
        expected_host: &str,
        request: &[u8],
        responder: Option<Box<dyn FnOnce(IncomingSubmission) + Send>>,
    ) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (incoming_tx, mut incoming_rx) =
            futures_channel::mpsc::unbounded::<IncomingSubmission>();
        let path = expected_path.to_owned();
        let host = expected_host.to_owned();

        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            handle_connection(&mut stream, &path, &host, &incoming_tx).await;
        });

        let responder_task = match responder {
            Some(f) => Some(tokio::spawn(async move {
                if let Some(sub) = incoming_rx.next().await {
                    f(sub);
                }
            })),
            None => {
                drop(incoming_rx);
                None
            }
        };

        let mut client = TcpStream::connect(addr).await.unwrap();
        let _ = client.write_all(request).await;
        let _ = client.shutdown().await;
        let mut response = Vec::new();
        let _ = client.read_to_end(&mut response).await;
        server.await.unwrap();
        if let Some(task) = responder_task {
            task.await.unwrap();
        }
        String::from_utf8_lossy(&response).into_owned()
    }

    #[test]
    fn constant_time_equality_handles_matches_mismatches_and_lengths() {
        assert!(ct_eq(b"/s/abcd", b"/s/abcd"));
        assert!(!ct_eq(b"/s/abcd", b"/s/abce"));
        assert!(!ct_eq(b"/s/abcd", b"/s/abc"));
        assert!(ct_eq(b"", b""));
    }

    #[test]
    fn incoming_submission_respond_and_session_extend() {
        let (sub, mut rx) = IncomingSubmission::for_test(b"synthetic-config");
        assert_eq!(sub.payload.as_slice(), b"synthetic-config");
        sub.respond(Ok(()));
        assert_eq!(rx.try_recv(), Ok(Some(Ok(()))));

        let (_tx, incoming_rx) = futures_channel::mpsc::unbounded();
        let (_exp_tx, exp_rx) = futures_channel::oneshot::channel();
        let session = HandoffSession::for_test(incoming_rx, exp_rx);
        session.extend();
        assert!(session.short_url.starts_with("http://"));
    }

    #[test]
    fn handle_connection_get_returns_setup_html_and_security_headers() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let req = b"GET /s/token123 HTTP/1.1\r\nHost: 192.0.2.1:8080\r\n\r\n";
            let res = exchange("/s/token123", "192.0.2.1:8080", req, None).await;
            assert!(res.starts_with("HTTP/1.1 200 OK\r\n"), "{res}");
            assert!(res.contains("Content-Type: text/html; charset=utf-8\r\n"));
            assert!(res.contains("Cache-Control: no-store\r\n"));
            assert!(res.contains("X-Content-Type-Options: nosniff\r\n"));
            assert!(res.contains("X-Frame-Options: DENY\r\n"));
            assert!(res.ends_with(SETUP_HTML));
        });
    }

    #[test]
    fn handle_connection_rejects_wrong_host_wrong_path_oversized_headers_and_bad_method() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let wrong_host = b"GET /s/token123 HTTP/1.1\r\nHost: 192.0.2.99:8080\r\n\r\n";
            let res = exchange("/s/token123", "192.0.2.1:8080", wrong_host, None).await;
            assert!(res.starts_with("HTTP/1.1 404 Not Found\r\n"), "{res}");

            let wrong_path = b"GET /s/other HTTP/1.1\r\nHost: 192.0.2.1:8080\r\n\r\n";
            let res = exchange("/s/token123", "192.0.2.1:8080", wrong_path, None).await;
            assert!(res.starts_with("HTTP/1.1 404 Not Found\r\n"), "{res}");

            let big_header = format!(
                "GET /s/token123 HTTP/1.1\r\nX-Pad: {}\r\n\r\n",
                "a".repeat(12000)
            );
            let res = exchange("/s/token123", "192.0.2.1:8080", big_header.as_bytes(), None).await;
            assert!(
                res.starts_with("HTTP/1.1 431 Request Header Fields Too Large\r\n"),
                "{res}"
            );

            let bad_method = b"DELETE /s/token123 HTTP/1.1\r\nHost: 192.0.2.1:8080\r\n\r\n";
            let res = exchange("/s/token123", "192.0.2.1:8080", bad_method, None).await;
            assert!(
                res.starts_with("HTTP/1.1 405 Method Not Allowed\r\n"),
                "{res}"
            );
        });
    }

    #[test]
    fn handle_connection_post_validates_length_truncation_and_replies() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            // Zero Content-Length -> 422
            let empty =
                b"POST /s/tok HTTP/1.1\r\nHost: 192.0.2.1:8080\r\nContent-Length: 0\r\n\r\n";
            let res = exchange("/s/tok", "192.0.2.1:8080", empty, None).await;
            assert!(
                res.starts_with("HTTP/1.1 422 Unprocessable Entity\r\n"),
                "{res}"
            );

            // Truncated upload -> 400
            let short =
                b"POST /s/tok HTTP/1.1\r\nHost: 192.0.2.1:8080\r\nContent-Length: 20\r\n\r\nabc";
            let res = exchange("/s/tok", "192.0.2.1:8080", short, None).await;
            assert!(res.starts_with("HTTP/1.1 400 Bad Request\r\n"), "{res}");

            // Receiver already closed -> 410 Gone
            let valid =
                b"POST /s/tok HTTP/1.1\r\nHost: 192.0.2.1:8080\r\nContent-Length: 5\r\n\r\nhello";
            let res = exchange("/s/tok", "192.0.2.1:8080", valid, None).await;
            assert!(res.starts_with("HTTP/1.1 410 Gone\r\n"), "{res}");

            // Receiver accepts -> 200 OK
            let res = exchange(
                "/s/tok",
                "192.0.2.1:8080",
                valid,
                Some(Box::new(|sub| {
                    assert_eq!(sub.payload.as_slice(), b"hello");
                    sub.respond(Ok(()));
                })),
            )
            .await;
            assert!(res.starts_with("HTTP/1.1 200 OK\r\n"), "{res}");
            assert!(res.contains("Sent! Finish setup on your TV."));

            // Receiver rejects -> 422 with message
            let res = exchange(
                "/s/tok",
                "192.0.2.1:8080",
                valid,
                Some(Box::new(|sub| sub.respond(Err("Bad link".to_owned())))),
            )
            .await;
            assert!(
                res.starts_with("HTTP/1.1 422 Unprocessable Entity\r\n"),
                "{res}"
            );
            assert!(res.ends_with("Bad link"));

            // Receiver drops reply channel without responding -> 410 Gone
            let res = exchange("/s/tok", "192.0.2.1:8080", valid, Some(Box::new(|_sub| {}))).await;
            assert!(res.starts_with("HTTP/1.1 410 Gone\r\n"), "{res}");
            assert!(res.contains("Setup was closed on the TV."));
        });
    }

    #[test]
    fn handle_connection_reads_body_across_multiple_chunks() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let (incoming_tx, mut incoming_rx) =
                futures_channel::mpsc::unbounded::<IncomingSubmission>();
            let server = tokio::spawn(async move {
                let (mut stream, _) = listener.accept().await.unwrap();
                handle_connection(&mut stream, "/s/tok", "192.0.2.1:8080", &incoming_tx).await;
            });
            // More than two 2048-byte buffers force multiple body reads even
            // if the first read already includes part of the body.
            let body: Vec<u8> = (0..4097).map(|i| (i % 251) as u8).collect();
            let mut request = format!(
                "POST /s/tok HTTP/1.1\r\nHost: 192.0.2.1:8080\r\nContent-Length: {}\r\n\r\n",
                body.len()
            )
            .into_bytes();
            request.extend_from_slice(&body);
            let responder = tokio::spawn(async move {
                let sub = incoming_rx.next().await.unwrap();
                assert_eq!(sub.payload.as_slice(), body.as_slice());
                sub.respond(Ok(()));
            });

            let mut client = TcpStream::connect(addr).await.unwrap();
            client.write_all(&request).await.unwrap();
            client.shutdown().await.unwrap();

            let mut response = Vec::new();
            client.read_to_end(&mut response).await.unwrap();
            server.await.unwrap();
            responder.await.unwrap();
            let text = String::from_utf8_lossy(&response);
            assert!(text.starts_with("HTTP/1.1 200 OK\r\n"), "{text}");
        });
    }
}
