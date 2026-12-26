use crate::utils::diagnostics::trace_log;
use std::net::SocketAddr;
use std::sync::OnceLock;
use std::time::Duration;
use ureq::config::Config;
use ureq::http::Uri;
use ureq::unversioned::resolver::{DefaultResolver, ResolvedSocketAddrs, Resolver};
use ureq::unversioned::transport::{DefaultConnector, NextTimeout};
use ureq::{Agent, Error};

/// Interleaves IPv4 addresses ahead of IPv6 so hosts with blackholed IPv6 routes
/// connect cleanly on IPv4 without exhausting the geometric connect budget first,
/// while still retaining IPv6 addresses in fallback order for IPv6-only networks.
#[derive(Debug, Default)]
struct InterleavedDualStackResolver {
    inner: DefaultResolver,
}

impl Resolver for InterleavedDualStackResolver {
    fn resolve(
        &self,
        uri: &Uri,
        config: &Config,
        timeout: NextTimeout,
    ) -> Result<ResolvedSocketAddrs, Error> {
        let resolved = self.inner.resolve(uri, config, timeout)?;
        let mut reordered = self.empty();
        for addr in interleave_ipv4_first(resolved.iter().copied()) {
            reordered.push(addr);
        }
        trace_log(
            "Http",
            format!(
                "resolved {} -> {:?}",
                uri.host().unwrap_or(""),
                &reordered[..]
            ),
        );
        Ok(reordered)
    }
}

pub fn interleave_ipv4_first<I>(addrs: I) -> Vec<SocketAddr>
where
    I: IntoIterator<Item = SocketAddr>,
{
    let mut v4 = Vec::new();
    let mut v6 = Vec::new();
    for addr in addrs {
        if addr.is_ipv4() {
            v4.push(addr);
        } else {
            v6.push(addr);
        }
    }
    let max_len = v4.len().max(v6.len());
    let mut out = Vec::with_capacity(v4.len() + v6.len());
    for i in 0..max_len {
        if let Some(&a) = v4.get(i) {
            out.push(a);
        }
        if let Some(&a) = v6.get(i) {
            out.push(a);
        }
    }
    out
}

/// Shared pooled HTTP agent configured with dual-stack IPv4-first ordering,
/// long-lived keep-alive reuse, and larger socket/TLS streaming buffers for uploads.
pub fn shared_http_agent() -> &'static Agent {
    static AGENT: OnceLock<Agent> = OnceLock::new();
    AGENT.get_or_init(|| {
        let cfg = Agent::config_builder()
            .timeout_connect(Some(Duration::from_secs(8)))
            .timeout_recv_response(Some(Duration::from_secs(20)))
            .timeout_global(Some(Duration::from_secs(45)))
            .input_buffer_size(256 * 1024)
            .output_buffer_size(512 * 1024)
            .max_idle_connections(24)
            .max_idle_connections_per_host(8)
            .max_idle_age(Duration::from_secs(120))
            .build();
        Agent::with_parts(
            cfg,
            DefaultConnector::default(),
            InterleavedDualStackResolver::default(),
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_interleave_ipv4_first_prioritizes_v4_before_v6() {
        let addrs: Vec<SocketAddr> = vec![
            "[2600:9000::1]:443".parse().unwrap(),
            "[2600:9000::2]:443".parse().unwrap(),
            "[2600:9000::3]:443".parse().unwrap(),
            "54.192.151.104:443".parse().unwrap(),
            "54.192.151.68:443".parse().unwrap(),
        ];
        let ordered = interleave_ipv4_first(addrs);
        assert_eq!(
            ordered,
            vec![
                "54.192.151.104:443".parse().unwrap(),
                "[2600:9000::1]:443".parse().unwrap(),
                "54.192.151.68:443".parse().unwrap(),
                "[2600:9000::2]:443".parse().unwrap(),
                "[2600:9000::3]:443".parse().unwrap(),
            ]
        );
    }

    #[test]
    fn test_interleave_preserves_v6_only() {
        let addrs: Vec<SocketAddr> = vec![
            "[2606:4700::1]:443".parse().unwrap(),
            "[2606:4700::2]:443".parse().unwrap(),
        ];
        let ordered = interleave_ipv4_first(addrs.clone());
        assert_eq!(ordered, addrs);
    }
}
