//! Parsing of the IP ranges that get probed to find peers on other subnets.
//! Accepted forms: `10.0.1.0/24`, `10.0.1.10-10.0.1.80`, or a single `10.0.1.7`.

use anyhow::{anyhow, bail, Result};
use ipnet::Ipv4Net;
use std::net::Ipv4Addr;

pub const MAX_HOSTS: usize = 65_536;

pub fn expand(spec: &str) -> Result<Vec<Ipv4Addr>> {
    let s = spec.trim();
    if let Some((a, b)) = s.split_once('-') {
        let a = ip(a)?;
        let b = ip(b)?;
        let (a, b) = (u32::from(a), u32::from(b));
        if b < a {
            bail!("the range ends before it starts");
        }
        if (b - a) as usize >= MAX_HOSTS {
            bail!("ranges can hold at most 65,536 addresses");
        }
        Ok((a..=b).map(Ipv4Addr::from).collect())
    } else if s.contains('/') {
        let net: Ipv4Net = s
            .parse()
            .map_err(|_| anyhow!("“{s}” is not a valid range like 10.0.1.0/24"))?;
        if net.prefix_len() < 16 {
            bail!("ranges larger than /16 are not allowed");
        }
        Ok(net.trunc().hosts().collect())
    } else {
        Ok(vec![ip(s)?])
    }
}

fn ip(s: &str) -> Result<Ipv4Addr> {
    let s = s.trim();
    s.parse()
        .map_err(|_| anyhow!("“{s}” is not an IPv4 address"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cidr() {
        let v = expand("192.168.5.0/24").unwrap();
        assert_eq!(v.len(), 254);
        assert_eq!(v[0], Ipv4Addr::new(192, 168, 5, 1));
        assert_eq!(v[253], Ipv4Addr::new(192, 168, 5, 254));
        assert_eq!(expand("10.0.0.0/16").unwrap().len(), 65_534);
        assert_eq!(expand("10.0.0.7/32").unwrap(), vec![Ipv4Addr::new(10, 0, 0, 7)]);
        // non-aligned network address is truncated
        assert_eq!(expand("10.1.2.99/24").unwrap()[0], Ipv4Addr::new(10, 1, 2, 1));
    }

    #[test]
    fn dash_and_single() {
        let v = expand(" 10.0.1.10 - 10.0.1.12 ").unwrap();
        assert_eq!(v, vec![
            Ipv4Addr::new(10, 0, 1, 10),
            Ipv4Addr::new(10, 0, 1, 11),
            Ipv4Addr::new(10, 0, 1, 12)
        ]);
        assert_eq!(expand("172.16.0.4").unwrap().len(), 1);
    }

    #[test]
    fn rejects() {
        assert!(expand("10.0.0.0/8").is_err());
        assert!(expand("10.0.1.9-10.0.1.1").is_err());
        assert!(expand("10.0.0.0-10.2.0.0").is_err());
        assert!(expand("hello").is_err());
        assert!(expand("300.1.1.1").is_err());
        assert!(expand("").is_err());
    }
}
