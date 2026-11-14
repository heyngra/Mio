use std::fmt;
use std::net::{IpAddr, SocketAddr};

use crate::conf::{Conf, Net};
use crate::profiles::Scope;

pub const IFACE: &str = "mio-wg";
pub const TABLE: u32 = 51820;
pub const FWMARK: u32 = 51820;
pub const NFT_TABLE: &str = "mio_vpn";
pub const PRIO_SUPPRESS: u32 = 5180;
pub const PRIO_MARK: u32 = 5181;
pub const PRIO_OIF: u32 = 5182;
pub const PRIO_FROM: u32 = 5183;
pub const PRIORITIES: [u32; 4] = [PRIO_SUPPRESS, PRIO_MARK, PRIO_OIF, PRIO_FROM];

#[derive(Clone, PartialEq, Eq)]
pub struct Cmd {
    pub program: &'static str,
    pub args: Vec<String>,
    pub stdin: Option<String>,
}

impl fmt::Debug for Cmd {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} {}", self.program, self.args.join(" "))?;
        if let Some(stdin) = &self.stdin {
            write!(f, " <{} bytes>", stdin.len())?;
        }
        Ok(())
    }
}

impl Cmd {
    pub fn new(program: &'static str, args: &[&str]) -> Cmd {
        Cmd {
            program,
            args: args.iter().map(|a| (*a).to_owned()).collect(),
            stdin: None,
        }
    }

    fn with_stdin(mut self, stdin: String) -> Cmd {
        self.stdin = Some(stdin);
        self
    }
}

fn family(v6: bool) -> &'static str {
    if v6 { "-6" } else { "-4" }
}

fn ip(v6: bool, args: &[&str]) -> Cmd {
    let mut all = vec![family(v6)];
    all.extend_from_slice(args);
    Cmd::new("ip", &all)
}

fn families(nets: impl Iterator<Item = IpAddr>) -> Vec<bool> {
    let mut v4 = false;
    let mut v6 = false;
    for addr in nets {
        v4 |= addr.is_ipv4();
        v6 |= addr.is_ipv6();
    }
    [(v4, false), (v6, true)]
        .into_iter()
        .filter_map(|(present, v6)| present.then_some(v6))
        .collect()
}

pub fn kill_rules(endpoints: &[SocketAddr]) -> String {
    let mut rules = format!(
        "table inet {NFT_TABLE}\ndelete table inet {NFT_TABLE}\ntable inet {NFT_TABLE} {{\n\
         \tchain output {{\n\
         \t\ttype filter hook output priority filter; policy drop;\n\
         \t\toifname \"lo\" accept\n\
         \t\toifname \"{IFACE}\" accept\n\
         \t\tmeta mark {FWMARK} accept\n"
    );
    for endpoint in endpoints {
        let fam = if endpoint.is_ipv4() { "ip" } else { "ip6" };
        rules.push_str(&format!(
            "\t\t{fam} daddr {} udp dport {} accept\n",
            endpoint.ip(),
            endpoint.port()
        ));
    }
    rules.push_str(
        "\t\tudp sport 68 udp dport 67 accept\n\
         \t\tudp sport 546 udp dport 547 accept\n\
         \t\tip daddr { 10.0.0.0/8, 172.16.0.0/12, 192.168.0.0/16, 169.254.0.0/16, 224.0.0.0/4, 255.255.255.255 } accept\n\
         \t\tip6 daddr { fe80::/10, fc00::/7, ff00::/8 } accept\n\
         \t}\n}\n",
    );
    rules
}

pub fn up(conf: &Conf, endpoints: &[SocketAddr], scope: Scope, kill_switch: bool) -> Vec<Cmd> {
    let mut cmds = Vec::new();
    let all = scope == Scope::All;
    if all && kill_switch {
        cmds.push(Cmd::new("nft", &["-f", "-"]).with_stdin(kill_rules(endpoints)));
    }
    cmds.push(Cmd::new("ip", &["link", "add", IFACE, "type", "wireguard"]));
    cmds.push(
        Cmd::new("wg", &["setconf", IFACE, "/dev/stdin"])
            .with_stdin(conf.device_text(endpoints, all.then_some(FWMARK))),
    );
    for address in &conf.addresses {
        cmds.push(Cmd::new(
            "ip",
            &["address", "add", &address.to_string(), "dev", IFACE],
        ));
    }
    let mtu = conf.mtu().to_string();
    cmds.push(Cmd::new(
        "ip",
        &["link", "set", "dev", IFACE, "mtu", &mtu, "up"],
    ));
    let table = TABLE.to_string();
    for net in conf.allowed_ips() {
        cmds.push(ip(
            net.addr.is_ipv6(),
            &[
                "route",
                "replace",
                &net.to_string(),
                "dev",
                IFACE,
                "table",
                &table,
            ],
        ));
    }
    let routed = families(conf.allowed_ips().map(|n: &Net| n.addr));
    if all {
        let mark = FWMARK.to_string();
        for v6 in routed {
            cmds.push(ip(
                v6,
                &[
                    "rule",
                    "add",
                    "lookup",
                    "main",
                    "suppress_prefixlength",
                    "0",
                    "priority",
                    &PRIO_SUPPRESS.to_string(),
                ],
            ));
            cmds.push(ip(
                v6,
                &[
                    "rule",
                    "add",
                    "not",
                    "fwmark",
                    &mark,
                    "lookup",
                    &table,
                    "priority",
                    &PRIO_MARK.to_string(),
                ],
            ));
        }
        if !conf.dns.is_empty() {
            let mut dns = vec!["dns", IFACE];
            let servers: Vec<String> = conf.dns.iter().map(IpAddr::to_string).collect();
            dns.extend(servers.iter().map(String::as_str));
            cmds.push(Cmd::new("resolvectl", &dns));
            cmds.push(Cmd::new("resolvectl", &["domain", IFACE, "~."]));
            cmds.push(Cmd::new("resolvectl", &["default-route", IFACE, "yes"]));
        }
    } else {
        for v6 in routed {
            cmds.push(ip(
                v6,
                &[
                    "rule",
                    "add",
                    "oif",
                    IFACE,
                    "lookup",
                    &table,
                    "priority",
                    &PRIO_OIF.to_string(),
                ],
            ));
        }
        for address in &conf.addresses {
            cmds.push(ip(
                address.addr.is_ipv6(),
                &[
                    "rule",
                    "add",
                    "from",
                    &address.addr.to_string(),
                    "lookup",
                    &table,
                    "priority",
                    &PRIO_FROM.to_string(),
                ],
            ));
        }
    }
    cmds
}

pub fn rule_delete(v6: bool, priority: u32) -> Cmd {
    ip(v6, &["rule", "del", "priority", &priority.to_string()])
}

pub fn down_tail() -> Vec<Cmd> {
    let table = TABLE.to_string();
    vec![
        ip(false, &["route", "flush", "table", &table]),
        ip(true, &["route", "flush", "table", &table]),
        Cmd::new("ip", &["link", "del", IFACE]),
    ]
}

pub fn nft_delete() -> Cmd {
    Cmd::new("nft", &["delete", "table", "inet", NFT_TABLE])
}

pub fn set_endpoints(conf: &Conf, endpoints: &[SocketAddr]) -> Vec<Cmd> {
    conf.peers
        .iter()
        .zip(endpoints)
        .map(|(peer, endpoint)| {
            Cmd::new(
                "wg",
                &[
                    "set",
                    IFACE,
                    "peer",
                    &peer.public_key.encode(),
                    "endpoint",
                    &endpoint.to_string(),
                ],
            )
        })
        .collect()
}

pub fn handshakes() -> Cmd {
    Cmd::new("wg", &["show", IFACE, "latest-handshakes"])
}

pub fn latest_handshake(output: &str) -> Option<u64> {
    output
        .lines()
        .filter_map(|line| line.split_whitespace().nth(1)?.parse::<u64>().ok())
        .filter(|t| *t > 0)
        .max()
}

#[cfg(test)]
mod tests {
    use super::*;

    const PRIVATE: &str = "yAnz5TF+lXXJte14tji3zlMNq+hd2rYUIgJBgB3fBmk=";

    fn conf(extra_address: &str, allowed: &str, dns: &str) -> Conf {
        Conf::parse(&format!(
            "[Interface]\nPrivateKey = {PRIVATE}\nAddress = 10.64.0.2/32{extra_address}\n{dns}\n\
             [Peer]\nPublicKey = xTIBA5rboUvnH4htodjb6e697QjLERt1NAB4mZqp8Dg=\nEndpoint = vpn.example.org:51820\nAllowedIPs = {allowed}\n"
        ))
        .unwrap()
    }

    fn shown(cmds: &[Cmd]) -> Vec<String> {
        cmds.iter().map(|c| format!("{c:?}")).collect()
    }

    fn endpoint() -> Vec<SocketAddr> {
        vec!["203.0.113.7:51820".parse().unwrap()]
    }

    #[test]
    fn torrents_only_routes_nothing_by_default_and_binds_replies_to_the_tunnel() {
        let mut lines = shown(&up(
            &conf("", "0.0.0.0/0", "DNS = 10.64.0.1"),
            &endpoint(),
            Scope::Torrents,
            true,
        ));
        assert!(lines[1].starts_with("wg setconf mio-wg /dev/stdin <"));
        lines.remove(1);
        assert_eq!(
            lines,
            [
                "ip link add mio-wg type wireguard",
                "ip address add 10.64.0.2/32 dev mio-wg",
                "ip link set dev mio-wg mtu 1420 up",
                "ip -4 route replace 0.0.0.0/0 dev mio-wg table 51820",
                "ip -4 rule add oif mio-wg lookup 51820 priority 5182",
                "ip -4 rule add from 10.64.0.2 lookup 51820 priority 5183",
            ]
        );
        assert!(!lines.iter().any(|l| l.contains("route add default")
            || l.contains("resolvectl")
            || l.starts_with("nft")));
    }

    #[test]
    fn all_traffic_takes_the_default_route_excludes_the_endpoint_and_switches_dns() {
        let cmds = up(
            &conf(", fd00::2/128", "0.0.0.0/0, ::/0", "DNS = 10.64.0.1"),
            &endpoint(),
            Scope::All,
            true,
        );
        let lines = shown(&cmds);
        assert!(lines[0].starts_with("nft -f -"));
        assert!(cmds[2].stdin.as_ref().unwrap().contains("FwMark = 51820"));
        for line in [
            "ip -6 route replace ::/0 dev mio-wg table 51820",
            "ip -4 rule add lookup main suppress_prefixlength 0 priority 5180",
            "ip -4 rule add not fwmark 51820 lookup 51820 priority 5181",
            "ip -6 rule add not fwmark 51820 lookup 51820 priority 5181",
            "resolvectl dns mio-wg 10.64.0.1",
            "resolvectl domain mio-wg ~.",
            "resolvectl default-route mio-wg yes",
        ] {
            assert!(lines.iter().any(|l| l == line), "{line}");
        }
        assert!(!lines.iter().any(|l| l.contains(" oif ")));
    }

    #[test]
    fn the_kill_switch_firewall_is_only_for_all_traffic() {
        let c = conf("", "0.0.0.0/0", "");
        assert!(!shown(&up(&c, &endpoint(), Scope::All, false))[0].starts_with("nft"));
        assert!(
            !shown(&up(&c, &endpoint(), Scope::Torrents, true))
                .iter()
                .any(|l| l.starts_with("nft"))
        );
        assert!(
            !shown(&up(&c, &endpoint(), Scope::All, true))
                .iter()
                .any(|l| l.starts_with("resolvectl"))
        );
    }

    #[test]
    fn kill_rules_drop_everything_but_the_tunnel_endpoint_dhcp_and_lan() {
        let rules = kill_rules(&[
            "203.0.113.7:51820".parse().unwrap(),
            "[2001:db8::1]:443".parse().unwrap(),
        ]);
        assert!(rules.starts_with("table inet mio_vpn\ndelete table inet mio_vpn\n"));
        for part in [
            "policy drop;",
            "oifname \"mio-wg\" accept",
            "meta mark 51820 accept",
            "ip daddr 203.0.113.7 udp dport 51820 accept",
            "ip6 daddr 2001:db8::1 udp dport 443 accept",
            "udp sport 68 udp dport 67 accept",
            "192.168.0.0/16",
            "fe80::/10",
        ] {
            assert!(rules.contains(part), "{part}");
        }
    }

    #[test]
    fn private_keys_never_reach_argv() {
        let c = conf("", "0.0.0.0/0", "");
        for cmd in up(&c, &endpoint(), Scope::All, true)
            .into_iter()
            .chain(set_endpoints(&c, &endpoint()))
        {
            assert!(!cmd.args.iter().any(|a| a.contains(PRIVATE)));
            assert!(!format!("{cmd:?}").contains(PRIVATE));
        }
    }

    #[test]
    fn the_newest_handshake_wins_and_zero_means_never() {
        assert_eq!(latest_handshake("abc=\t0\n"), None);
        assert_eq!(
            latest_handshake("a=\t1700000000\nb=\t1700000100\n"),
            Some(1700000100)
        );
        assert_eq!(latest_handshake(""), None);
    }
}
