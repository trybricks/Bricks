//! HTTP clients and their DNS.
//!
//! Every HTTP client Bricks builds resolves names with hickory (pure Rust):
//! a static musl binary has no NSS for `getaddrinfo`, and the system
//! resolver would fail there without a word. The resolver tracks the current
//! `/etc/resolv.conf` contents (on Unix) and rebuilds automatically when the
//! system DNS configuration changes (for example after sleep, Wi-Fi switch, or
//! VPN reconnect) or after a lookup error. Use [`client_builder`] (or
//! [`client`]) instead of `reqwest::Client::builder()`.
//!
//! reqwest's own `hickory-dns` feature is not used: it pins an older
//! hickory (RUSTSEC-2026-0118, RUSTSEC-2026-0119).
//!
//! When the system configuration cannot be read as a whole (hickory 0.26
//! refuses macOS's list when it holds a scoped link-local server such as
//! `fe80::1%en0`), the servers of `/etc/resolv.conf` that can be used are
//! taken instead, the scoped link-local ones left out. With none left, the
//! error is reported: no public resolver is ever substituted.

use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

type BoxError = Box<dyn std::error::Error + Send + Sync>;

const DNS_CHECK_INTERVAL: Duration = Duration::from_secs(5);

struct CachedResolver {
    fingerprint: Option<String>,
    last_checked: Instant,
    resolver: Arc<hickory_resolver::TokioResolver>,
}

static RESOLVER: Mutex<Option<CachedResolver>> = Mutex::new(None);
static SHARED_CLIENT: LazyLock<reqwest::Client> = LazyLock::new(|| {
    client_builder()
        .tcp_nodelay(true)
        .pool_idle_timeout(Duration::from_secs(90))
        .build()
        .expect("the shared HTTP client (TLS backend) could not be initialised")
});

fn dns_fingerprint() -> Option<String> {
    #[cfg(unix)]
    {
        std::fs::read_to_string("/etc/resolv.conf").ok()
    }
    #[cfg(not(unix))]
    {
        None
    }
}

fn should_check_dns(last_checked: Instant, now: Instant, force_reload: bool) -> bool {
    force_reload || now.saturating_duration_since(last_checked) >= DNS_CHECK_INTERVAL
}

fn should_reload(cached: &CachedResolver, current: &Option<String>) -> bool {
    cached.fingerprint != *current
}

/// Name servers of a `resolv.conf` text that can be used as they are: IPv4
/// and IPv6 addresses; a zone (`%en0`) is dropped with its address when the
/// address is link-local (it cannot be reached without its interface).
pub fn usable_nameservers(resolv_conf: &str) -> Vec<IpAddr> {
    resolv_conf
        .lines()
        .filter_map(|l| {
            let l = l.split(['#', ';']).next()?.trim();
            let mut words = l.split_whitespace();
            (words.next()? == "nameserver").then(|| words.next())?
        })
        .filter_map(|addr| {
            let (ip, zone) = match addr.split_once('%') {
                Some((ip, zone)) => (ip, Some(zone)),
                None => (addr, None),
            };
            let ip: IpAddr = ip.parse().ok()?;
            let link_local = matches!(ip, IpAddr::V6(v6) if (v6.segments()[0] & 0xffc0) == 0xfe80);
            (zone.is_none() || !link_local).then_some(ip)
        })
        .collect()
}

fn builder() -> Result<
    hickory_resolver::ResolverBuilder<hickory_resolver::net::runtime::TokioRuntimeProvider>,
    BoxError,
> {
    match hickory_resolver::TokioResolver::builder_tokio() {
        Ok(b) => Ok(b),
        Err(system) => {
            let servers = std::fs::read_to_string("/etc/resolv.conf")
                .map(|t| usable_nameservers(&t))
                .unwrap_or_default();
            if servers.is_empty() {
                return Err(Box::new(system));
            }
            tracing::warn!(
                "DNS: the system configuration could not be read ({system}); using the {} usable \
                 server(s) of /etc/resolv.conf",
                servers.len()
            );
            let config = hickory_resolver::config::ResolverConfig::from_name_servers(
                servers
                    .into_iter()
                    .map(hickory_resolver::config::NameServerConfig::udp_and_tcp)
                    .collect(),
            );
            Ok(hickory_resolver::TokioResolver::builder_with_config(
                config,
                Default::default(),
            ))
        }
    }
}

fn build_resolver() -> Result<Arc<hickory_resolver::TokioResolver>, BoxError> {
    let mut b = builder()?;
    b.options_mut().ip_strategy = hickory_resolver::config::LookupIpStrategy::Ipv4AndIpv6;
    Ok(Arc::new(b.build()?))
}

fn current_resolver(
    force_reload: bool,
) -> Result<(Arc<hickory_resolver::TokioResolver>, Option<String>), BoxError> {
    let now = Instant::now();
    let mut guard = RESOLVER.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(cached) = guard.as_ref()
        && !should_check_dns(cached.last_checked, now, force_reload)
    {
        return Ok((Arc::clone(&cached.resolver), cached.fingerprint.clone()));
    }
    let fingerprint = dns_fingerprint();
    if !force_reload
        && let Some(cached) = guard.as_mut()
        && !should_reload(cached, &fingerprint)
    {
        cached.last_checked = now;
        return Ok((Arc::clone(&cached.resolver), cached.fingerprint.clone()));
    }
    let resolver = build_resolver()?;
    *guard = Some(CachedResolver {
        fingerprint: fingerprint.clone(),
        last_checked: now,
        resolver: Arc::clone(&resolver),
    });
    Ok((resolver, fingerprint))
}

/// The addresses of `host` (IPv4 and IPv6). Reloads the resolver when
/// `/etc/resolv.conf` changes or once after a lookup error so network switches
/// and wakeups never leave the process pinned to stale DNS servers.
pub async fn lookup(host: &str) -> Result<Vec<IpAddr>, BoxError> {
    let (resolver, _) = current_resolver(false)?;
    match resolver.lookup_ip(host).await {
        Ok(found) => Ok(found.iter().collect()),
        Err(first_err) => {
            let (fresh, _) = match current_resolver(true) {
                Ok(pair) => pair,
                Err(_) => return Err(Box::new(first_err)),
            };
            Ok(fresh.lookup_ip(host).await?.iter().collect())
        }
    }
}

/// reqwest's resolver: [`lookup`].
#[derive(Debug, Clone, Copy, Default)]
pub struct HickoryDns;

impl reqwest::dns::Resolve for HickoryDns {
    fn resolve(&self, name: reqwest::dns::Name) -> reqwest::dns::Resolving {
        Box::pin(async move {
            let addrs: Vec<SocketAddr> = lookup(name.as_str())
                .await?
                .into_iter()
                .map(|ip| SocketAddr::new(ip, 0))
                .collect();
            Ok(Box::new(addrs.into_iter()) as reqwest::dns::Addrs)
        })
    }
}

/// A client builder that resolves names with [`HickoryDns`].
pub fn client_builder() -> reqwest::ClientBuilder {
    reqwest::Client::builder().dns_resolver(Arc::new(HickoryDns))
}

/// A default client with [`HickoryDns`] (like `reqwest::Client::new()`,
/// which panics if TLS cannot be initialised).
pub fn client() -> reqwest::Client {
    client_builder()
        .build()
        .expect("the HTTP client (TLS backend) could not be initialised")
}

/// Process-wide shared HTTP client with [`HickoryDns`], `TCP_NODELAY`, and a
/// 90-second idle pool timeout so repeated requests reuse connections.
pub fn shared_client() -> reqwest::Client {
    SHARED_CLIENT.clone()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usable_servers_are_read_and_scoped_link_local_ones_left_out() {
        let conf = "# generated\nsearch home\nnameserver fe80::1%en0\nnameserver 2001:db8::53\n\
                    nameserver 192.168.1.1 # router\nnameserver not-an-ip\noptions ndots:1\n\
                    nameserver fd00::1%en1\n";
        let ips: Vec<String> = usable_nameservers(conf)
            .iter()
            .map(|i| i.to_string())
            .collect();
        assert_eq!(ips, vec!["2001:db8::53", "192.168.1.1", "fd00::1"]);
        assert!(usable_nameservers("nameserver fe80::1%en0\n").is_empty());
    }

    /// Literal addresses and `localhost` resolve without any network.
    #[tokio::test]
    async fn local_names_resolve_without_the_network() {
        let ips = lookup("127.0.0.1").await.unwrap();
        assert_eq!(ips, vec!["127.0.0.1".parse::<IpAddr>().unwrap()]);
        let ips = lookup("localhost").await.unwrap();
        assert!(ips.iter().all(|ip| ip.is_loopback()), "{ips:?}");
    }

    /// A public name through this machine's DNS (network: run with
    /// `--ignored`).
    #[tokio::test]
    #[ignore]
    async fn a_public_name_resolves_through_the_system_servers() {
        let ips = lookup("example.com").await.unwrap();
        assert!(!ips.is_empty());
    }

    /// A client built here talks to a local server through the shared
    /// resolver.
    #[tokio::test]
    async fn a_client_reaches_a_local_server() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            let (mut s, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 1024];
            let _ = s.read(&mut buf).await;
            let _ = s
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok")
                .await;
        });
        let body = client()
            .get(format!("http://localhost:{port}/"))
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap();
        assert_eq!(body, "ok");
    }

    #[tokio::test]
    async fn shared_client_reuses_connection_for_repeated_local_requests() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let accepts = Arc::new(AtomicUsize::new(0));
        let accepts_server = Arc::clone(&accepts);

        let server = tokio::spawn(async move {
            loop {
                let Ok((mut s, _)) = listener.accept().await else {
                    break;
                };
                accepts_server.fetch_add(1, Ordering::SeqCst);
                tokio::spawn(async move {
                    let mut buf = Vec::with_capacity(1024);
                    let mut tmp = [0u8; 512];
                    loop {
                        buf.clear();
                        loop {
                            match s.read(&mut tmp).await {
                                Ok(0) | Err(_) => return,
                                Ok(n) => {
                                    buf.extend_from_slice(&tmp[..n]);
                                    if buf.windows(4).any(|w| w == b"\r\n\r\n") {
                                        break;
                                    }
                                }
                            }
                        }
                        if s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok")
                            .await
                            .is_err()
                        {
                            return;
                        }
                    }
                });
            }
        });

        let url = format!("http://127.0.0.1:{port}/");
        let first = shared_client()
            .get(&url)
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap();
        let second = shared_client()
            .get(&url)
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap();
        assert_eq!(first, "ok");
        assert_eq!(second, "ok");
        assert_eq!(accepts.load(Ordering::SeqCst), 1);

        server.abort();
    }

    #[test]
    fn resolver_skips_reload_within_ttl_unless_forced() {
        let base = Instant::now();
        assert!(!should_check_dns(base, base, false));
        assert!(!should_check_dns(
            base,
            base + Duration::from_secs(4),
            false
        ));
        assert!(should_check_dns(base, base + Duration::from_secs(5), false));
        assert!(should_check_dns(base, base + Duration::from_secs(1), true));
        assert!(should_check_dns(base, base, true));
    }

    #[test]
    fn resolver_reloads_when_dns_fingerprint_changes() {
        let resolver = build_resolver().expect("resolver");
        let cached = CachedResolver {
            fingerprint: Some("nameserver 192.168.1.1\n".into()),
            last_checked: Instant::now(),
            resolver,
        };
        assert!(!should_reload(
            &cached,
            &Some("nameserver 192.168.1.1\n".into())
        ));
        assert!(should_reload(
            &cached,
            &Some("nameserver 10.0.0.1\n".into())
        ));
        assert!(should_reload(&cached, &None));
    }
}
