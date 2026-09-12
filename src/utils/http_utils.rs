// Shared HTTP utilities — single source of truth for SSRF validation.
// validate_url() and is_private_ip() are the canonical implementations
// used by both web_fetch and http_request MCP tools.

use std::net::{IpAddr, SocketAddr};
use std::sync::OnceLock;
use url::Host;

pub struct ValidatedUrl {
    pub url: url::Url,
    pub pinned_addrs: Vec<SocketAddr>,
}

pub async fn validate_url(url_str: &str) -> Result<ValidatedUrl, String> {
    let url = url::Url::parse(url_str).map_err(|e| format!("Invalid URL: {}", e))?;

    let scheme = url.scheme().to_lowercase();
    if scheme != "http" && scheme != "https" {
        return Err(format!(
            "URL scheme '{}' is not allowed. Only http and https are supported.",
            scheme
        ));
    }

    let host = url.host().ok_or_else(|| "URL missing host".to_string())?;
    let port = url.port_or_known_default().unwrap_or(80);

    let mut pinned_addrs = Vec::new();

    match host {
        Host::Domain(domain) => {
            let domain_lower = domain.to_lowercase();
            if domain_lower == "localhost"
                || domain_lower.ends_with(".localhost")
                || domain_lower == "127.0.0.1"
                || domain_lower == "0.0.0.0"
            {
                return Err(format!(
                    "Access to internal host '{}' is not allowed.",
                    domain
                ));
            }
            let host_str = format!("{}:{}", domain, port);
            let addrs: Vec<SocketAddr> = tokio::net::lookup_host(&host_str)
                .await
                .map_err(|e| format!("DNS resolution failed: {}", e))?
                .collect();
            if addrs.is_empty() {
                return Err("DNS resolution returned no addresses".to_string());
            }
            for addr in addrs {
                if is_private_ip(addr.ip()) {
                    return Err(format!(
                        "Access to private IP '{}' (resolved from '{}') is not allowed.",
                        addr.ip(),
                        domain
                    ));
                }
                pinned_addrs.push(addr);
            }
        }
        Host::Ipv4(ip) => {
            if is_private_ip(IpAddr::V4(ip)) {
                return Err(format!("Access to private IP '{}' is not allowed.", ip));
            }
            pinned_addrs.push(SocketAddr::new(IpAddr::V4(ip), port));
        }
        Host::Ipv6(ip) => {
            if is_private_ip(IpAddr::V6(ip)) {
                return Err(format!("Access to private IP '{}' is not allowed.", ip));
            }
            pinned_addrs.push(SocketAddr::new(IpAddr::V6(ip), port));
        }
    }

    Ok(ValidatedUrl { url, pinned_addrs })
}

/// Extract an IPv4-mapped IPv6 address (`::ffff:a.b.c.d`).
fn extract_ipv4_mapped(segments: &[u16]) -> Option<std::net::Ipv4Addr> {
    if segments[0..5] == [0, 0, 0, 0, 0] && segments[5] == 0xffff {
        Some(std::net::Ipv4Addr::from(u32::from_be_bytes([
            (segments[6] >> 8) as u8,
            (segments[6] & 0xff) as u8,
            (segments[7] >> 8) as u8,
            (segments[7] & 0xff) as u8,
        ])))
    } else {
        None
    }
}

/// Extract an IPv4-compatible IPv6 address (`::a.b.c.d`, deprecated in RFC 4291).
fn extract_ipv4_compatible(segments: &[u16]) -> Option<std::net::Ipv4Addr> {
    if segments[0..6] == [0, 0, 0, 0, 0, 0] && (segments[6] != 0 || segments[7] != 0) {
        Some(std::net::Ipv4Addr::from(u32::from_be_bytes([
            (segments[6] >> 8) as u8,
            (segments[6] & 0xff) as u8,
            (segments[7] >> 8) as u8,
            (segments[7] & 0xff) as u8,
        ])))
    } else {
        None
    }
}

/// Browser-like User-Agent for every outbound HTTP request.
///
/// A bot-style UA makes some sites and search endpoints downgrade or block
/// responses. Chrome freezes the minor/build/patch components of its UA
/// string to `0.0.0` (UA reduction), so the form below is what a current
/// Chrome actually sends.
pub(crate) const USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/152.0.0.0 Safari/537.36";

/// Shared `reqwest::Client` with unified timeout, User-Agent, and redirect policy.
pub fn shared_http_client() -> &'static reqwest::Client {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(30))
            .connect_timeout(std::time::Duration::from_secs(10))
            .user_agent(USER_AGENT)
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .expect("Failed to build HTTP client")
    })
}

pub fn is_private_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ipv4) => {
            let octets = ipv4.octets();
            octets[0] == 127
                || octets[0] == 10
                || (octets[0] == 172 && (octets[1] >= 16 && octets[1] <= 31))
                || (octets[0] == 192 && octets[1] == 168)
                || (octets[0] == 169 && octets[1] == 254)
                || octets[0] == 0
                || (octets[0] == 100 && (octets[1] & 0xC0) == 0x40) // CGNAT 100.64.0.0/10
                || octets[0] >= 224 // multicast (224.0.0.0/4) + reserved (240.0.0.0/4)
        }
        IpAddr::V6(ipv6) => {
            let segments = ipv6.segments();
            if let Some(mapped_ipv4) = extract_ipv4_mapped(&segments) {
                return is_private_ip(IpAddr::V4(mapped_ipv4));
            }
            if let Some(compatible_ipv4) = extract_ipv4_compatible(&segments) {
                return is_private_ip(IpAddr::V4(compatible_ipv4));
            }
            segments == [0, 0, 0, 0, 0, 0, 0, 1]
                || segments == [0, 0, 0, 0, 0, 0, 0, 0]
                || (segments[0] & 0xfe00) == 0xfc00
                || (segments[0] & 0xffc0) == 0xfe80
                || (segments[0] & 0xff00) == 0xff00
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn test_validate_url_allows_public() {
        assert!(validate_url("https://example.com").await.is_ok());
        assert!(validate_url("http://httpbin.org/get").await.is_ok());
    }

    #[tokio::test]
    async fn test_validate_url_rejects_localhost() {
        assert!(validate_url("http://localhost:8080").await.is_err());
        assert!(validate_url("http://127.0.0.1").await.is_err());
    }

    #[tokio::test]
    async fn test_validate_url_rejects_private_ip() {
        assert!(validate_url("http://10.0.0.1").await.is_err());
        assert!(validate_url("http://192.168.1.1").await.is_err());
        assert!(validate_url("http://172.16.0.1").await.is_err());
    }

    #[test]
    fn test_is_private_ip() {
        assert!(is_private_ip(IpAddr::V4(std::net::Ipv4Addr::new(
            127, 0, 0, 1
        ))));
        assert!(is_private_ip(IpAddr::V4(std::net::Ipv4Addr::new(
            10, 0, 0, 1
        ))));
        assert!(is_private_ip(IpAddr::V4(std::net::Ipv4Addr::new(
            192, 168, 1, 1
        ))));
        assert!(is_private_ip(IpAddr::V4(std::net::Ipv4Addr::new(
            172, 16, 0, 1
        ))));
        assert!(!is_private_ip(IpAddr::V4(std::net::Ipv4Addr::new(
            8, 8, 8, 8
        ))));
        assert!(is_private_ip(IpAddr::V4(std::net::Ipv4Addr::new(
            100, 64, 0, 1
        ))));
        assert!(is_private_ip(IpAddr::V4(std::net::Ipv4Addr::new(
            224, 0, 0, 1
        ))));
        assert!(is_private_ip(IpAddr::V4(std::net::Ipv4Addr::new(
            240, 0, 0, 1
        ))));
    }

    #[test]
    fn test_is_private_ip_ipv4_mapped() {
        // ::ffff:127.0.0.1 (IPv4-mapped loopback)
        assert!(is_private_ip(IpAddr::V6(std::net::Ipv6Addr::new(
            0, 0, 0, 0, 0, 0xffff, 0x7f00, 1
        ))));
        // ::ffff:192.168.1.1 (IPv4-mapped private)
        assert!(is_private_ip(IpAddr::V6(std::net::Ipv6Addr::new(
            0, 0, 0, 0, 0, 0xffff, 0xc0a8, 0x0101
        ))));
        // ::ffff:8.8.8.8 (IPv4-mapped public)
        assert!(!is_private_ip(IpAddr::V6(std::net::Ipv6Addr::new(
            0, 0, 0, 0, 0, 0xffff, 0x0808, 0x0808
        ))));
    }

    #[test]
    fn test_is_private_ip_ipv4_compatible() {
        // ::127.0.0.1 (IPv4-compatible loopback)
        assert!(is_private_ip(IpAddr::V6(std::net::Ipv6Addr::new(
            0, 0, 0, 0, 0, 0, 0x7f00, 1
        ))));
        // ::10.0.0.1 (IPv4-compatible private)
        assert!(is_private_ip(IpAddr::V6(std::net::Ipv6Addr::new(
            0, 0, 0, 0, 0, 0, 0x0a00, 1
        ))));
        // ::192.168.1.1 (IPv4-compatible private)
        assert!(is_private_ip(IpAddr::V6(std::net::Ipv6Addr::new(
            0, 0, 0, 0, 0, 0, 0xc0a8, 0x0101
        ))));
        // ::1.2.3.4 (IPv4-compatible public)
        assert!(!is_private_ip(IpAddr::V6(std::net::Ipv6Addr::new(
            0, 0, 0, 0, 0, 0, 0x0102, 0x0304
        ))));
    }
}
