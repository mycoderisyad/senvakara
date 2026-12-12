//! `/proc/net/dev`: byte and packet counters per interface.

use serde::{Deserialize, Serialize};

use super::numbers;

/// The counters of one interface since it appeared.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NetDev {
    pub interface: String,
    pub rx_bytes: u64,
    pub rx_packets: u64,
    pub rx_errors: u64,
    pub rx_dropped: u64,
    pub tx_bytes: u64,
    pub tx_packets: u64,
    pub tx_errors: u64,
    pub tx_dropped: u64,
}

/// One `iface: <16 counters>` line. The interface name must be one word
/// and at least nine counters must be numbers; the header lines and lines
/// of other files fail that.
pub(super) fn line(line: &str) -> Option<NetDev> {
    let (interface, rest) = line.split_once(':')?;
    let interface = interface.trim();
    let f: Vec<u64> = numbers(rest);
    if f.len() < 9 || interface.is_empty() || interface.contains(' ') {
        return None;
    }
    let at = |i: usize| f.get(i).copied().unwrap_or(0);
    Some(NetDev {
        interface: interface.to_string(),
        rx_bytes: at(0),
        rx_packets: at(1),
        rx_errors: at(2),
        rx_dropped: at(3),
        tx_bytes: at(8),
        tx_packets: at(9),
        tx_errors: at(10),
        tx_dropped: at(11),
    })
}

/// Parses `/proc/net/dev`, every interface in file order, loopback
/// included.
pub fn parse_net_dev(text: &str) -> Vec<NetDev> {
    text.lines().filter_map(line).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEXT: &str = "Inter-|   Receive                                                |  Transmit
 face |bytes    packets errs drop fifo frame compressed multicast|bytes    packets errs drop fifo colls carrier compressed
    lo:   52774     434    0    0    0     0          0         0    52774     434    0    0    0     0       0          0
  eth0: 221598666   22183    0    0    0     0          0         0 76813132   30379    0    0    0     0       0          0
br-3dd06f31b6fc:     252       9    0    0    0     0          0         0      580       6    0    0    0     0       0          0
";

    #[test]
    fn every_interface_is_read_and_headers_skipped() {
        let all = parse_net_dev(TEXT);
        let names: Vec<&str> = all.iter().map(|n| n.interface.as_str()).collect();
        assert_eq!(names, ["lo", "eth0", "br-3dd06f31b6fc"]);
        assert_eq!((all[1].rx_bytes, all[1].tx_bytes), (221598666, 76813132));
        assert_eq!(all[1].tx_packets, 30379);
    }

    #[test]
    fn a_line_cut_short_is_skipped() {
        assert!(parse_net_dev("  eth0: 1 2 3 4 5 6 7 8\n").is_empty());
        assert!(parse_net_dev(": 1 2 3 4 5 6 7 8 9\n").is_empty());
        assert!(parse_net_dev("a b: 1 2 3 4 5 6 7 8 9\n").is_empty());
    }
}
