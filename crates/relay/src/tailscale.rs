//! Tailscale overlay transport adapter (`UpstreamAuth` enrollment model).
//!
//! Morino never blocks implicit Direct/Relay channels on Tailscale enrollment:
//! clients without an active Tailnet CGNAT interface report
//! [`ClientRouteReadiness::NeedsUpstreamAuth`] and are skipped in `0ms`.
use std::{future::Future, io, net::Ipv4Addr, pin::Pin, sync::Arc, time::Duration};

use morino_transport::remote_tls::{BoxedAsyncStream, RelayDialPurpose, configure_tcp_keepalive};
use tokio::net::TcpStream;

use crate::model::{
    ClientRouteReadiness, RelayClientGrant, RelayDialer, RelayEndpoint, RelayHostControl,
    RelayIncoming, RelayProviderKind, RelayStatus, RouteEnrollment,
};

pub const DEFAULT_TAILSCALE_AUTH_URL: &str = "https://login.tailscale.com";
const DEFAULT_TAILSCALE_PORT: u16 = 47879;

/// Returns `true` when `addr` sits inside the RFC 6598 CGNAT range (`100.64.0.0/10`)
/// used by Tailscale nodes.
pub fn is_tailscale_cgnat_ipv4(addr: Ipv4Addr) -> bool {
    let octets = addr.octets();
    octets[0] == 100 && (64..=127).contains(&octets[1])
}

/// Detect a local active Tailscale IPv4 interface address, if one is present.
pub fn local_tailscale_ipv4() -> Option<Ipv4Addr> {
    #[cfg(unix)]
    {
        use std::ffi::CStr;

        unsafe {
            let mut addrs: *mut libc::ifaddrs = std::ptr::null_mut();
            if libc::getifaddrs(&mut addrs) != 0 || addrs.is_null() {
                return None;
            }
            let mut found = None;
            let mut cursor = addrs;
            while !cursor.is_null() {
                let ifa = &*cursor;
                cursor = ifa.ifa_next;
                if ifa.ifa_addr.is_null() || ifa.ifa_name.is_null() {
                    continue;
                }
                let flags = ifa.ifa_flags as i32;
                if (flags & libc::IFF_UP) == 0 || (flags & libc::IFF_LOOPBACK) != 0 {
                    continue;
                }
                if (*ifa.ifa_addr).sa_family as i32 != libc::AF_INET {
                    continue;
                }
                let name = CStr::from_ptr(ifa.ifa_name).to_string_lossy();
                let lower = name.to_ascii_lowercase();
                if !(lower.starts_with("tailscale")
                    || lower.starts_with("utun")
                    || lower.starts_with("ts"))
                {
                    continue;
                }
                let sin = &*(ifa.ifa_addr as *const libc::sockaddr_in);
                let ip = Ipv4Addr::from(u32::from_be(sin.sin_addr.s_addr));
                if is_tailscale_cgnat_ipv4(ip) {
                    found = Some(ip);
                    break;
                }
            }
            libc::freeifaddrs(addrs);
            found
        }
    }
    #[cfg(not(unix))]
    {
        None
    }
}

/// Host-side Tailscale transport handle.
///
/// Advertises the configured Tailnet hostname/target to paired clients without
/// blocking implicit LAN or Morino Relay transports. When this host has not
/// joined a Tailnet yet, it reports [`RelayStatus::NeedsAuth`].
pub struct TailscaleRelayHost {
    hostname: String,
    tailnet_id: Option<String>,
    listen_port: u16,
    auth_url: String,
}

impl TailscaleRelayHost {
    pub fn start(
        hostname: String,
        tailnet_id: Option<String>,
        listen_port: Option<u16>,
    ) -> io::Result<(Arc<dyn RelayHostControl>, RelayIncoming)> {
        let trimmed_host = hostname.trim().to_owned();
        if trimmed_host.is_empty() || trimmed_host.chars().any(char::is_control) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Tailscale hostname must not be empty",
            ));
        }
        let cleaned_tailnet = tailnet_id
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty());
        let (_tx, rx) = tokio::sync::mpsc::channel(1);
        let auth_url = DEFAULT_TAILSCALE_AUTH_URL.to_owned();
        let host = Arc::new(Self {
            hostname: trimmed_host,
            tailnet_id: cleaned_tailnet,
            listen_port: listen_port.unwrap_or(DEFAULT_TAILSCALE_PORT),
            auth_url,
        });
        Ok((host, RelayIncoming::new(rx)))
    }

    fn advertised_target(&self) -> String {
        if let Some(tailnet) = &self.tailnet_id
            && !self.hostname.contains('.')
        {
            format!("{}.{}", self.hostname, tailnet)
        } else {
            self.hostname.clone()
        }
    }
}

impl RelayHostControl for TailscaleRelayHost {
    fn kind(&self) -> RelayProviderKind {
        RelayProviderKind::Tailscale
    }

    fn status(&self) -> RelayStatus {
        if let Some(ip) = local_tailscale_ipv4() {
            RelayStatus::Connected {
                endpoint_summary: format!("{ip}:{}", self.listen_port),
            }
        } else {
            RelayStatus::NeedsAuth {
                auth_url: self.auth_url.clone(),
            }
        }
    }

    fn mint_pairing_endpoint(
        &self,
        _session_id: &str,
        _ttl_secs: u64,
    ) -> io::Result<RelayEndpoint> {
        Ok(RelayEndpoint::Tailscale {
            target: self.advertised_target(),
            port: self.listen_port,
            tailnet_id: self.tailnet_id.clone(),
        })
    }

    fn mint_client_grant(&self, _device_id: &str) -> io::Result<RelayClientGrant> {
        Ok(RelayClientGrant::Tailscale {
            target: self.advertised_target(),
            port: self.listen_port,
            tailnet_id: self.tailnet_id.clone(),
            enrollment_url: Some(self.auth_url.clone()),
        })
    }

    fn revoke_device(&self, _device_id: &str) {
        // Tailscale carries the same inner TLS 1.3 + mTLS stream, so daemon-side
        // DeviceLookup revocation immediately terminates active overlay sessions.
    }
}

/// Client-side Tailscale dialer.
pub struct TailscaleRelayDialer {
    target: String,
    port: u16,
    enrollment_url: String,
}

impl TailscaleRelayDialer {
    pub fn new(target: String, port: u16, enrollment_url: Option<String>) -> io::Result<Self> {
        let trimmed = target.trim().to_owned();
        if trimmed.is_empty() || trimmed.chars().any(char::is_control) || port == 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid Tailscale target or port",
            ));
        }
        let url = enrollment_url
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| DEFAULT_TAILSCALE_AUTH_URL.to_owned());
        Ok(Self {
            target: trimmed,
            port,
            enrollment_url: url,
        })
    }
}

impl RelayDialer for TailscaleRelayDialer {
    fn kind(&self) -> RelayProviderKind {
        RelayProviderKind::Tailscale
    }

    fn enrollment(&self) -> RouteEnrollment {
        RouteEnrollment::UpstreamAuth {
            network_label: "Tailscale".to_owned(),
            upstream_url: Some(self.enrollment_url.clone()),
        }
    }

    fn readiness(&self) -> ClientRouteReadiness {
        if local_tailscale_ipv4().is_some() {
            ClientRouteReadiness::Ready
        } else {
            ClientRouteReadiness::NeedsUpstreamAuth {
                network_label: "Tailscale".to_owned(),
                auth_url: self.enrollment_url.clone(),
            }
        }
    }

    fn head_start_delay(&self, _has_direct_endpoints: bool) -> Duration {
        Duration::ZERO
    }

    fn dial(
        &self,
        _purpose: RelayDialPurpose,
    ) -> Pin<Box<dyn Future<Output = io::Result<BoxedAsyncStream>> + Send + '_>> {
        Box::pin(async move {
            if local_tailscale_ipv4().is_none() {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "Tailscale network authorization required",
                ));
            }
            let addr = format!("{}:{}", self.target, self.port);
            let stream = tokio::time::timeout(Duration::from_secs(4), TcpStream::connect(&addr))
                .await
                .map_err(|_| {
                    io::Error::new(io::ErrorKind::TimedOut, "Tailscale connection timed out")
                })??;
            configure_tcp_keepalive(&stream);
            Ok(Box::new(stream) as BoxedAsyncStream)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_tailscale_cgnat_range() {
        assert!(is_tailscale_cgnat_ipv4(Ipv4Addr::new(100, 64, 0, 1)));
        assert!(is_tailscale_cgnat_ipv4(Ipv4Addr::new(100, 100, 100, 100)));
        assert!(is_tailscale_cgnat_ipv4(Ipv4Addr::new(100, 127, 255, 254)));
        assert!(!is_tailscale_cgnat_ipv4(Ipv4Addr::new(100, 63, 255, 255)));
        assert!(!is_tailscale_cgnat_ipv4(Ipv4Addr::new(100, 128, 0, 1)));
        assert!(!is_tailscale_cgnat_ipv4(Ipv4Addr::new(192, 168, 1, 10)));
    }

    #[test]
    fn tailscale_dialer_reports_upstream_auth_enrollment() {
        let dialer = TailscaleRelayDialer::new(
            "mac-studio.example.ts.net".to_owned(),
            47879,
            Some("https://login.tailscale.com".to_owned()),
        )
        .unwrap();
        assert_eq!(
            dialer.enrollment(),
            RouteEnrollment::UpstreamAuth {
                network_label: "Tailscale".to_owned(),
                upstream_url: Some("https://login.tailscale.com".to_owned()),
            }
        );
        assert_eq!(dialer.head_start_delay(true), Duration::ZERO);
    }
}
