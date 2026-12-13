//! What every storefront does around serving: the key of its cookies, the
//! proxies it trusts, and stopping when told to.

use std::net::IpAddr;

use topcoat_cookie::Key;
use topcoat_router::IpNet;

/// The key the shopper cookies are encrypted with, from a secret of at
/// least 32 bytes every replica of the app shares. Without one, a random
/// key: the cookies of a browser are then lost on restart.
pub fn cookie_key(secret: Option<&str>) -> anyhow::Result<Key> {
    match secret {
        Some(secret) if secret.len() >= 32 => Ok(Key::derive_from(secret.as_bytes())),
        Some(_) => anyhow::bail!("the cookie key must be at least 32 bytes"),
        None => Ok(Key::generate()),
    }
}

/// The reverse proxies in front of the app, from comma-separated addresses
/// or CIDR networks (`10.0.0.0/8,fd00::/8`): theirs is the
/// `X-Forwarded-For` that names the shopper.
pub fn trusted_proxies(value: &str) -> anyhow::Result<Vec<IpNet>> {
    value
        .split(',')
        .map(str::trim)
        .filter(|entry| !entry.is_empty())
        .map(|entry| {
            entry
                .parse::<IpNet>()
                .or_else(|_| entry.parse::<IpAddr>().map(IpNet::from))
                .map_err(|_| anyhow::anyhow!("{entry:?} is not an IP address or a CIDR network"))
        })
        .collect()
}

/// Resolves when the process is told to stop: Ctrl+C, or `SIGTERM` on Unix.
pub async fn shutdown_signal() {
    let ctrl_c = async {
        tokio::signal::ctrl_c()
            .await
            .expect("failed to install the Ctrl+C signal handler");
    };

    #[cfg(unix)]
    let terminate = async {
        tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            .expect("failed to install the SIGTERM signal handler")
            .recv()
            .await;
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        () = ctrl_c => {}
        () = terminate => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trusted_proxies_read_addresses_and_networks() {
        assert!(trusted_proxies("").unwrap().is_empty());
        assert_eq!(
            trusted_proxies("10.0.0.0/8, 192.168.1.1,fd00::/8")
                .unwrap()
                .len(),
            3
        );
        assert!(trusted_proxies("nope").is_err());
    }

    #[test]
    fn a_cookie_key_needs_32_bytes() {
        assert!(cookie_key(Some("too short")).is_err());
        assert!(cookie_key(Some(&"k".repeat(32))).is_ok());
        assert!(cookie_key(None).is_ok());
    }
}
