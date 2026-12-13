//! DNS policy for content-supplied URLs. Return the vetted socket addresses to
//! reqwest directly: validating then resolving again would allow DNS rebinding.
use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use std::{io, net::SocketAddr};

#[derive(Debug, Default)]
pub struct PublicResolver;

pub(crate) fn checked(addresses: Vec<SocketAddr>) -> io::Result<Addrs> {
    if addresses.is_empty()
        || addresses
            .iter()
            .any(|a| !iptv_providers::content_url::public_ip(a.ip()))
    {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "content host resolved to a non-public address",
        ));
    }
    Ok(Box::new(addresses.into_iter()))
}
impl Resolve for PublicResolver {
    fn resolve(&self, name: Name) -> Resolving {
        Box::pin(async move {
            #[cfg(feature = "test-support")]
            hermetic::refuse_reserved_async(name.as_str(), "public").await?;
            let addresses = tokio::net::lookup_host((name.as_str(), 0)).await?.collect();
            checked(addresses).map_err(Into::into)
        })
    }
}

/// `builder` for a client that resolves through the host, as reqwest does by
/// default. Test builds (`test-support`) install [`hermetic::SystemResolver`]
/// instead; production builds return `builder` unchanged.
pub(crate) fn system_dns(builder: reqwest::ClientBuilder) -> reqwest::ClientBuilder {
    #[cfg(feature = "test-support")]
    return builder.dns_resolver(std::sync::Arc::new(hermetic::SystemResolver));
    #[cfg(not(feature = "test-support"))]
    builder
}

/// Hermetic name resolution for test builds. Fixtures name their fake
/// providers under the reserved `.test` top-level domain (RFC 6761), which
/// never resolves. Asking the host's resolver anyway makes a test wait on
/// that resolver: a slow or unreachable one held playback past the harness's
/// waits (#496). Such names fail here at once, as NXDOMAIN would; every
/// other name resolves as in production.
#[cfg(feature = "test-support")]
mod hermetic {
    use reqwest::dns::{Addrs, Name, Resolve, Resolving};
    use std::io;

    /// Whether `name` is `test` or under it, ignoring case and a final dot.
    pub(super) fn reserved(name: &str) -> bool {
        let name = name.strip_suffix('.').unwrap_or(name).as_bytes();
        name.eq_ignore_ascii_case(b"test")
            || name.len() > 5 && name[name.len() - 5..].eq_ignore_ascii_case(b".test")
    }

    pub(super) async fn refuse_reserved_async(name: &str, phase: &str) -> io::Result<()> {
        refuse_reserved_with(name, phase, None).await
    }

    pub(super) async fn refuse_reserved_with(
        name: &str,
        phase: &str,
        controller: Option<&crate::dns_delay::Controller>,
    ) -> io::Result<()> {
        if reserved(name) {
            match controller {
                Some(controller) => controller.wait(phase).await,
                None => crate::dns_delay::wait(phase).await,
            }
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "test-support: names under .test never resolve",
            ));
        }
        Ok(())
    }

    #[cfg(test)]
    pub(super) fn refuse_reserved(name: &str) -> io::Result<()> {
        if reserved(name) {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "test-support: names under .test never resolve",
            ));
        }
        Ok(())
    }

    /// The host's resolver, as reqwest's default, but hermetic for `.test`.
    #[derive(Debug, Default)]
    pub(super) struct SystemResolver;

    impl Resolve for SystemResolver {
        fn resolve(&self, name: Name) -> Resolving {
            Box::pin(async move {
                refuse_reserved_async(name.as_str(), "system").await?;
                let addresses: Vec<_> =
                    tokio::net::lookup_host((name.as_str(), 0)).await?.collect();
                let addresses: Addrs = Box::new(addresses.into_iter());
                Ok(addresses)
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(feature = "test-support")]
    #[test]
    fn test_builds_never_ask_the_host_for_reserved_test_names() {
        for name in ["test", "example.test", "portal.EXAMPLE.Test", "a.b.test."] {
            assert!(hermetic::reserved(name), "{name}");
            let error = hermetic::refuse_reserved(name).unwrap_err();
            assert_eq!(error.kind(), std::io::ErrorKind::NotFound);
        }
        for name in [
            "localhost",
            "example.com",
            "contest",
            "test.example",
            "attest",
            "x.tests",
        ] {
            assert!(!hermetic::reserved(name), "{name}");
            assert!(hermetic::refuse_reserved(name).is_ok(), "{name}");
        }
    }
    #[cfg(feature = "test-support")]
    #[tokio::test]
    async fn reserved_test_names_record_completed_and_cancelled_dns_boundary_delays() {
        let dir = std::env::temp_dir().join(format!("iptv-net-dns-delay-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let log_file = dir.join("dns.jsonl");
        let _ = std::fs::remove_file(&log_file);

        let pairs = [
            ("IPTV_TEST_BOUNDARY_DELAY_MS", "25"),
            ("IPTV_TEST_BOUNDARY_DELAY_OPERATION", "dns"),
            ("IPTV_TEST_SCENARIO", "iptv_net::dns_unit"),
            ("IPTV_TEST_BOUNDARY_DELAY_LOG", log_file.to_str().unwrap()),
        ];
        let cfg = crate::dns_delay::Config::from_lookup(|key| {
            pairs
                .iter()
                .find(|(k, _)| *k == key)
                .map(|(_, v)| (*v).to_string())
        });
        let controller = crate::dns_delay::Controller::new(cfg);

        // Non-.test names must not arm the DNS boundary delay.
        hermetic::refuse_reserved_with("example.com", "public", Some(&controller))
            .await
            .unwrap();
        assert!(!log_file.exists());

        // .test names delay in real time and return NotFound, recording a completed hit.
        let started = std::time::Instant::now();
        let err =
            hermetic::refuse_reserved_with("stream.example.test", "public", Some(&controller))
                .await
                .unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::NotFound);
        assert!(
            started.elapsed() >= std::time::Duration::from_millis(15),
            "expected real-time DNS delay before NXDOMAIN"
        );

        // Dropping the pending future cancels immediately and records a cancelled hit.
        let cancel_log = dir.join("dns-cancel.jsonl");
        let _ = std::fs::remove_file(&cancel_log);
        let cancel_pairs = [
            ("IPTV_TEST_BOUNDARY_DELAY_MS", "5000"),
            ("IPTV_TEST_BOUNDARY_DELAY_OPERATION", "dns"),
            ("IPTV_TEST_BOUNDARY_DELAY_PHASE", "system"),
            ("IPTV_TEST_SCENARIO", "iptv_net::dns_cancel"),
            ("IPTV_TEST_BOUNDARY_DELAY_LOG", cancel_log.to_str().unwrap()),
        ];
        let cancel_cfg = crate::dns_delay::Config::from_lookup(|key| {
            cancel_pairs
                .iter()
                .find(|(k, _)| *k == key)
                .map(|(_, v)| (*v).to_string())
        });
        let cancel_controller = crate::dns_delay::Controller::new(cancel_cfg);
        let started = std::time::Instant::now();
        let _ = tokio::time::timeout(
            std::time::Duration::from_millis(20),
            hermetic::refuse_reserved_with(
                "portal.example.test",
                "system",
                Some(&cancel_controller),
            ),
        )
        .await;
        assert!(started.elapsed() < std::time::Duration::from_secs(1));

        let completed = std::fs::read_to_string(&log_file).unwrap();
        assert!(
            completed.contains("\"operation\":\"dns\"")
                && completed.contains("\"phase\":\"public\"")
                && completed.contains("\"scenario\":\"iptv_net::dns_unit\"")
                && completed.contains("\"occurrence\":1")
                && completed.contains("\"delay_ms\":25")
                && completed.contains("\"outcome\":\"completed\""),
            "unexpected completed record: {completed}"
        );

        let cancelled = std::fs::read_to_string(&cancel_log).unwrap();
        assert!(
            cancelled.contains("\"operation\":\"dns\"")
                && cancelled.contains("\"phase\":\"system\"")
                && cancelled.contains("\"scenario\":\"iptv_net::dns_cancel\"")
                && cancelled.contains("\"outcome\":\"cancelled\""),
            "unexpected cancelled record: {cancelled}"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn all_dns_answers_are_checked_before_returning_a_pinned_set() {
        assert!(
            checked(vec![
                "8.8.8.8:0".parse().unwrap(),
                "127.0.0.1:0".parse().unwrap()
            ])
            .is_err()
        );
        assert!(checked(vec!["[::ffff:10.0.0.1]:0".parse().unwrap()]).is_err());
        let mut addresses = checked(vec!["8.8.8.8:0".parse().unwrap()]).unwrap();
        assert_eq!(addresses.next().unwrap(), "8.8.8.8:0".parse().unwrap());
        assert!(addresses.next().is_none());
    }
}
