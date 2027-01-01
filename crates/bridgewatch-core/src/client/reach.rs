// SPDX-FileCopyrightText: Distronode Corporation
//
// SPDX-License-Identifier: Apache-2.0

//! Where the address of a request may be.
//!
//! Every request but one goes to the account's own server, whose address the
//! user wrote. The one that does not is the second leg of a job's log
//! ([`super::log::follow`]): its address comes from the server. This is what
//! that address is held to, before anything is sent to it.
//!
//! ⛔ The log's name is checked where it is looked up (`Checked`), not before: the
//! addresses that were checked are the ones the connection is made to. A second
//! lookup in between could give others. Where the account's server is, is a lookup
//! of its own, made when the log is asked for.
//!
//! ⚠️ With a proxy in between, the proxy looks the name up and connects, so a name
//! cannot be checked here. An address written as one still is.

use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, ToSocketAddrs as _};

/// Where the address of a request may be.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Reach {
    /// Anywhere: the server the account names.
    #[default]
    Anywhere,
    /// At public addresses only.
    Public,
    /// Anywhere but on this computer itself and at link-local addresses, unless
    /// the account's server is there too.
    NotHere {
        /// The host in the account's `base_url`.
        server: String,
    },
}

/// The kinds of address [`Reach`] tells apart.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Place {
    /// This computer: loopback, and the address that stands for any.
    Here,
    /// Only this network link, where cloud machines also find their metadata.
    LinkLocal,
    /// Some other network that is not the internet, or nothing at all.
    Private,
    /// The internet.
    Public,
}

/// Why the address of a log was not connected to.
#[derive(Debug, thiserror::Error)]
#[error(
    "the log is kept at {at}, {why}, so bridgewatch did not ask for it; open the log on the job's page"
)]
pub(super) struct Refused {
    at: String,
    why: &'static str,
}

impl Reach {
    /// What holds for a log's address on an account with this `base_url`.
    ///
    /// The services that everybody shares keep their logs on the internet. A
    /// server of one's own may keep them anywhere in its network, so there only
    /// what is never such a place is refused.
    pub fn of_log(base_url: &str) -> Self {
        let server = reqwest::Url::parse(base_url)
            .ok()
            .and_then(|url| Some(bare_host(&url)?.to_string()))
            .unwrap_or_default();
        let name = server.trim_end_matches('.');
        let shared = ["gitlab.com", "github.com", "api.github.com"].contains(&name)
            || name.ends_with(".ghe.com");
        if shared {
            Self::Public
        } else {
            Self::NotHere { server }
        }
    }

    /// What of `found`, the addresses of `host`, may be connected to. One that may
    /// not is enough to refuse: which of them is used is not known here.
    ///
    /// On a server of one's own a link-local address beside others is left out
    /// instead. A name of the local network (mDNS) often has one, and it says nothing
    /// against the others. `found` is taken and not lent, so that only what comes back
    /// can be connected to.
    pub(super) async fn check(
        &self,
        host: &str,
        found: Vec<SocketAddr>,
    ) -> Result<Vec<SocketAddr>, Refused> {
        let refuse = |address: &SocketAddr, why| {
            let ip = address.ip().to_string();
            let at = if ip == host {
                ip
            } else {
                format!("{host} ({ip})")
            };
            Err(Refused { at, why })
        };
        match self {
            Self::Anywhere => Ok(found),
            Self::Public => match found.iter().find(|a| place(a.ip()) != Place::Public) {
                Some(address) => refuse(address, "which is not a public address"),
                None => Ok(found),
            },
            Self::NotHere { server } => {
                const WHY: &str = "on this computer or its own link, and the server is not";
                let near = |a: &SocketAddr| matches!(place(a.ip()), Place::Here | Place::LinkLocal);
                if !found.iter().any(near) {
                    return Ok(found);
                }
                // Asked only now, and no answer is no reason to allow it.
                let server = addresses_of(server).await.unwrap_or_default();
                let servers: Vec<Place> = server.iter().map(|a| place(a.ip())).collect();
                let apart = |a: &SocketAddr, at| place(a.ip()) == at && !servers.contains(&at);
                if let Some(address) = found.iter().find(|a| apart(a, Place::Here)) {
                    return refuse(address, WHY);
                }
                let (out, left): (Vec<_>, Vec<_>) =
                    found.into_iter().partition(|a| apart(a, Place::LinkLocal));
                match out.first() {
                    Some(address) if left.is_empty() => refuse(address, WHY),
                    _ => Ok(left),
                }
            }
        }
    }
}

/// The host of a URL, an IPv6 address without its brackets.
pub(super) fn bare_host(url: &reqwest::Url) -> Option<&str> {
    url.host_str()
        .map(|host| host.trim_start_matches('[').trim_end_matches(']'))
}

/// The resolver of one request: `host`, the host in its URL, is held to `reach`.
///
/// Any other name is a proxy's, which the user chose, and is looked up as ever: no
/// redirect is followed, so there is no third name. So nothing here has to know
/// whether a proxy is set, or where.
///
/// ⛔ A name that is the host's in another spelling is the host's ([`same_host`]),
/// for what does not match is held to nothing.
#[derive(Debug)]
pub(super) struct Checked {
    pub(super) host: String,
    pub(super) reach: Reach,
}

impl reqwest::dns::Resolve for Checked {
    fn resolve(&self, name: reqwest::dns::Name) -> reqwest::dns::Resolving {
        let name = name.as_str().to_string();
        let reach = if same_host(&name, &self.host) {
            self.reach.clone()
        } else {
            Reach::Anywhere
        };
        Box::pin(async move {
            let found = addresses_of(&name).await?;
            let fit = reach.check(&name, found).await?;
            Ok(Box::new(fit.into_iter()) as reqwest::dns::Addrs)
        })
    }
}

/// Whether two names are one host: case makes no difference, and neither does the
/// dot at the end that says a name is complete.
fn same_host(one: &str, other: &str) -> bool {
    let bare = |name: &str| name.trim_end_matches('.').to_ascii_lowercase();
    bare(one) == bare(other)
}

/// What the system says a name's addresses are, with port 0, which the HTTP client
/// replaces. An address is its own. No name has none: Windows takes it for this
/// computer.
async fn addresses_of(host: &str) -> io::Result<Vec<SocketAddr>> {
    if host.is_empty() {
        return Ok(Vec::new());
    }
    let host = host.to_string();
    tokio::task::spawn_blocking(move || Ok((host.as_str(), 0).to_socket_addrs()?.collect()))
        .await
        .map_err(io::Error::other)?
}

fn place(ip: IpAddr) -> Place {
    match ip {
        IpAddr::V4(ip) => place_v4(ip),
        IpAddr::V6(ip) => match inner_v4(ip) {
            Some(inner) => place_v4(inner),
            None => place_v6(ip),
        },
    }
}

/// The IPv4 address that an IPv6 one only carries: `::ffff:a.b.c.d`, and
/// `64:ff9b::a.b.c.d`, which networks with IPv6 alone reach the rest through.
fn inner_v4(ip: Ipv6Addr) -> Option<Ipv4Addr> {
    let [a, b, c, d, e, f, high, low] = ip.segments();
    let translated = [a, b, c, d, e, f] == [0x64, 0xff9b, 0, 0, 0, 0];
    translated
        .then(|| Ipv4Addr::from((u32::from(high) << 16) | u32::from(low)))
        .or_else(|| ip.to_ipv4_mapped())
}

/// By the IANA registry of special-purpose addresses: everything that is listed
/// there as not globally reachable is not public, and neither is multicast.
fn place_v4(ip: Ipv4Addr) -> Place {
    match ip.octets() {
        [0 | 127, ..] => Place::Here,
        [169, 254, ..] => Place::LinkLocal,
        [10, ..]
        | [100, 64..=127, ..]
        | [172, 16..=31, ..]
        | [192, 0, 0 | 2, _]
        | [192, 88, 99, _]
        | [192, 168, ..]
        | [198, 18 | 19, ..]
        | [198, 51, 100, _]
        | [203, 0, 113, _]
        | [224..=255, ..] => Place::Private,
        _ => Place::Public,
    }
}

/// Global unicast is `2000::/3`. Of that, `2001::/23`, `2001:db8::/32`,
/// `2002::/16` (which carries any IPv4 address) and `3fff::/20` are not.
fn place_v6(ip: Ipv6Addr) -> Place {
    match ip.segments() {
        [0, 0, 0, 0, 0, 0, 0, 0 | 1] => Place::Here,
        [0xfe80..=0xfebf, ..] => Place::LinkLocal,
        [0x2001, 0..=0x1ff | 0xdb8, ..] | [0x2002, ..] | [0x3fff, 0..=0xfff, ..] => Place::Private,
        [0x2000..=0x3fff, ..] => Place::Public,
        _ => Place::Private,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(text: &str) -> IpAddr {
        text.parse().expect(text)
    }

    fn addresses(text: &str) -> Vec<SocketAddr> {
        let found = text.split_whitespace();
        found.map(|a| SocketAddr::new(ip(a), 0)).collect()
    }

    /// The first and the last address of each range, and its neighbours.
    #[test]
    fn every_kind_of_address_is_told_apart() {
        for (want, addresses) in [
            (
                Place::Here,
                "0.0.0.0 0.255.255.255 127.0.0.1 127.255.255.255 :: ::1 ::ffff:127.0.0.1 \
                 ::ffff:0.0.0.0 64:ff9b::127.0.0.1",
            ),
            (
                Place::LinkLocal,
                "169.254.0.0 169.254.169.254 169.254.255.255 fe80:: fe80::1 \
                 febf:ffff:ffff:ffff:ffff:ffff:ffff:ffff ::ffff:169.254.169.254 \
                 64:ff9b::169.254.169.254",
            ),
            (
                Place::Private,
                "10.0.0.0 10.255.255.255 100.64.0.0 100.127.255.255 172.16.0.0 172.31.255.255 \
                 192.0.0.0 192.0.0.255 192.0.2.1 192.88.99.1 192.168.0.0 192.168.255.255 \
                 198.18.0.0 198.19.255.255 198.51.100.1 203.0.113.1 224.0.0.1 239.255.255.255 \
                 240.0.0.1 255.255.255.255 ::ffff:10.0.0.1 64:ff9b::10.0.0.1 64:ff9b:1::1 \
                 ::2 ::127.0.0.1 100::1 2001:: 2001:1ff:ffff::1 2001:db8::1 2002:7f00:1::1 \
                 3fff:: 3fff:fff::1 4000::1 5f00::1 fc00::1 fdff::1 fe00::1 fec0::1 ff02::1",
            ),
            (
                Place::Public,
                "1.1.1.1 9.255.255.255 11.0.0.0 100.63.255.255 100.128.0.0 126.255.255.255 \
                 128.0.0.1 169.253.255.255 169.255.0.0 172.15.255.255 172.32.0.0 191.255.255.255 \
                 192.0.1.1 192.0.3.1 192.88.98.1 192.88.100.1 192.167.255.255 192.169.0.0 \
                 198.17.255.255 198.20.0.0 198.51.99.1 198.51.101.1 203.0.112.1 203.0.114.1 \
                 223.255.255.255 ::ffff:1.1.1.1 64:ff9b::1.1.1.1 2000::1 2001:200::1 \
                 2001:db7::1 2001:db9::1 2003::1 2606:4700::1111 3ffe::1 3fff:1000::1",
            ),
        ] {
            for address in addresses.split_whitespace() {
                assert_eq!(place(ip(address)), want, "{address}");
            }
        }
    }

    #[test]
    fn only_the_shared_services_are_held_to_public_addresses() {
        for url in [
            "https://gitlab.com",
            "https://GitLab.com:443/",
            "https://gitlab.com./",
            "https://api.github.com",
            "https://github.com",
            "https://api.acme.ghe.com",
        ] {
            assert_eq!(Reach::of_log(url), Reach::Public, "{url}");
        }
        for (url, server) in [
            ("https://gitlab.example.com/git", "gitlab.example.com"),
            ("https://gitlab.com.example.com", "gitlab.com.example.com"),
            ("https://notgitlab.com", "notgitlab.com"),
            ("https://ghe.com.example.com", "ghe.com.example.com"),
            ("http://localhost:8080", "localhost"),
            ("http://[::1]:8080", "::1"),
            ("not a url", ""),
        ] {
            let server = server.to_string();
            assert_eq!(Reach::of_log(url), Reach::NotHere { server }, "{url}");
        }
    }

    /// What the resolver is asked for is held to the reach when it is the URL's host,
    /// however either is spelled. Another name is a proxy's.
    #[tokio::test]
    async fn the_host_is_held_to_the_reach_in_every_spelling() {
        use reqwest::dns::Resolve as _;
        for (host, name, refused) in [
            ("localhost", "localhost", true),
            ("localhost", "LOCALHOST", true),
            ("LocalHost.", "localhost", true),
            ("localhost.", "LOCALHOST", true),
            ("logs.example", "localhost", false),
            ("localhost.example", "localhost", false),
        ] {
            let resolver = Checked {
                host: host.into(),
                reach: Reach::Public,
            };
            let found = resolver.resolve(name.parse().expect("a name")).await;
            let held = found.err().is_some_and(|e| e.is::<Refused>());
            assert_eq!(held, refused, "{name} for {host}");
        }
        for (one, other, same) in [
            ("logs.example.", "logs.example", true),
            ("logs.example", "LOGS.example.", true),
            ("logs.example", "ogs.example", false),
            ("logs.example", "logs.example.com", false),
        ] {
            assert_eq!(same_host(one, other), same, "{one}, {other}");
        }
    }

    #[tokio::test]
    async fn an_address_is_refused_by_what_the_account_allows() {
        const PUBLIC: &str = "which is not a public address";
        const HERE: &str = "on this computer or its own link, and the server is not";
        let own = |server: &str| Reach::NotHere {
            server: server.into(),
        };
        for (reach, found, refused) in [
            (Reach::Anywhere, "127.0.0.1 169.254.169.254 10.0.0.1", None),
            (Reach::Public, "1.1.1.1 2606:4700::1111", None),
            // One that is not public is enough, wherever it stands.
            (
                Reach::Public,
                "1.1.1.1 10.0.0.1",
                Some(("10.0.0.1", PUBLIC)),
            ),
            (
                Reach::Public,
                "127.0.0.1 1.1.1.1",
                Some(("127.0.0.1", PUBLIC)),
            ),
            (Reach::Public, "198.18.0.7", Some(("198.18.0.7", PUBLIC))),
            (
                own("10.0.0.5"),
                "1.1.1.1 10.0.0.1 192.168.1.9 fd00::1",
                None,
            ),
            (own("10.0.0.5"), "127.0.0.1", Some(("127.0.0.1", HERE))),
            (own("10.0.0.5"), "10.0.0.1 ::1", Some(("::1", HERE))),
            (
                own("10.0.0.5"),
                "169.254.169.254",
                Some(("169.254.169.254", HERE)),
            ),
            // The server is there too, and then that is where its logs are.
            (own("127.0.0.1"), "127.0.0.1 ::1", None),
            (own("::1"), "127.0.0.1", None),
            (own("localhost"), "127.0.0.1", None),
            (own("169.254.7.7"), "169.254.1.1", None),
            // One of the two is not the other.
            (
                own("127.0.0.1"),
                "169.254.169.254",
                Some(("169.254.169.254", HERE)),
            ),
            (own("169.254.7.7"), "127.0.0.1", Some(("127.0.0.1", HERE))),
            // A server whose own address is not known is not there.
            (own(""), "127.0.0.1", Some(("127.0.0.1", HERE))),
        ] {
            let said = reach.check("logs.example", addresses(found)).await;
            let said = said.map_err(|r| (r.at, r.why));
            let want = match refused {
                Some((ip, why)) => Err((format!("logs.example ({ip})"), why)),
                None => Ok(addresses(found)),
            };
            assert_eq!(said, want, "{reach:?}, {found}");
        }
        // An address that is its own name is not said twice.
        let said = Reach::Public.check("10.0.0.1", addresses("10.0.0.1")).await;
        assert_eq!(
            said.unwrap_err().to_string(),
            "the log is kept at 10.0.0.1, which is not a public address, so bridgewatch did not \
             ask for it; open the log on the job's page"
        );
    }

    /// A log store in the local network, `nas.local`, has a link-local address beside its
    /// others. ⛔ Only the others come back. With this computer among them, with nothing
    /// but link-local ones, or where the address has to be public, all are refused.
    #[tokio::test]
    async fn a_link_local_address_beside_others_is_left_out_on_a_server_of_ones_own() {
        let own = |server: &str| Reach::NotHere {
            server: server.into(),
        };
        for (reach, found, want) in [
            (
                own("10.0.0.5"),
                "fe80::1 192.168.1.9 fd00::1",
                Ok("192.168.1.9 fd00::1"),
            ),
            (own("10.0.0.5"), "169.254.169.254 10.0.0.1", Ok("10.0.0.1")),
            (
                own("10.0.0.5"),
                "10.0.0.1 ::ffff:169.254.169.254",
                Ok("10.0.0.1"),
            ),
            (own(""), "fe80::1 10.0.0.1", Ok("10.0.0.1")),
            // The server is at such an address too, so its log may be.
            (own("fe80::5"), "fe80::1 10.0.0.1", Ok("fe80::1 10.0.0.1")),
            (own("127.0.0.1"), "fe80::1 127.0.0.1", Ok("127.0.0.1")),
            (own("10.0.0.5"), "fe80::1 169.254.169.254", Err("fe80::1")),
            (
                own("10.0.0.5"),
                "fe80::1 10.0.0.1 127.0.0.1",
                Err("127.0.0.1"),
            ),
            (own("fe80::5"), "fe80::1 ::1", Err("::1")),
            (Reach::Public, "1.1.1.1 fe80::1", Err("fe80::1")),
            (
                Reach::Public,
                "1.1.1.1 169.254.169.254",
                Err("169.254.169.254"),
            ),
        ] {
            let said = reach.check("nas.local", addresses(found)).await;
            let said = said.map_err(|refused| refused.at);
            let want = want
                .map(addresses)
                .map_err(|ip| format!("nas.local ({ip})"));
            assert_eq!(said, want, "{reach:?}, {found}");
        }
    }
}
