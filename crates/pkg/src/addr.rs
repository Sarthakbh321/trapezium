//! Special IP addresses: the ranges neither guest requests (`network.block_private_ranges`) nor
//! the host's package downloads may reach, unless allowed by name.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

/// Addresses guest requests and package downloads must not reach unless allowed by name: unspecified, loopback,
/// private, shared (CGNAT), link-local (cloud metadata), documentation, benchmarking, multicast
/// and reserved ranges, IPv6 unique-local and site-local, and IPv4 addresses embedded in IPv6
/// (mapped, compatible, NAT64, 6to4, Teredo) when the embedded address is one of these.
#[must_use]
pub fn is_special(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_special_v4(v4),
        IpAddr::V6(v6) => is_special_v6(v6),
    }
}

fn is_special_v4(ip: Ipv4Addr) -> bool {
    let [a, b, c, _] = ip.octets();
    a == 0
        || a == 10
        || a == 127
        || (a == 100 && (64..128).contains(&b))
        || (a == 169 && b == 254)
        || (a == 172 && (16..32).contains(&b))
        || (a == 192 && b == 0 && c == 0)
        || (a == 192 && b == 0 && c == 2)
        || (a == 192 && b == 88 && c == 99)
        || (a == 192 && b == 168)
        || (a == 198 && (b == 18 || b == 19))
        || (a == 198 && b == 51 && c == 100)
        || (a == 203 && b == 0 && c == 113)
        || a >= 224
}

fn is_special_v6(ip: Ipv6Addr) -> bool {
    let s = ip.segments();
    if let Some(v4) = ip.to_ipv4_mapped() {
        return is_special_v4(v4);
    }
    let embedded = |hi: u16, lo: u16| Ipv4Addr::from((u32::from(hi) << 16) | u32::from(lo));
    match s {
        // Unspecified, loopback, and IPv4-compatible (deprecated) addresses.
        [0, 0, 0, 0, 0, 0, _, _] => true,
        // NAT64 (64:ff9b::/96, and the local-use 64:ff9b:1::/48).
        [0x64, 0xff9b, 0, 0, 0, 0, hi, lo] => is_special_v4(embedded(hi, lo)),
        [0x64, 0xff9b, 1, ..] => true,
        // 6to4: the IPv4 address follows the prefix.
        [0x2002, hi, lo, ..] => is_special_v4(embedded(hi, lo)),
        // Teredo, benchmarking, ORCHID and documentation.
        [0x2001, 0 | 2 | 0x10..=0x2f | 0xdb8, ..] => true,
        [0x3fff, ..] => true,
        // Unique local, site-local, link-local, multicast.
        [first, ..] => (first & 0xfe00) == 0xfc00 || (first & 0xffc0) >= 0xfe80,
    }
}
