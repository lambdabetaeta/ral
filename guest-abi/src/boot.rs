//! Session configuration arrives once through whitespace-separated `ral.` kernel words.
//! Non-`ral.` words are ignored; repeated keys take their last value.
//! Unknown or valueless `ral.` keys are refused.

use std::{fmt, net::Ipv4Addr};

use crate::link::{LINK, Link};
use crate::ports;

pub const PREFIX: &str = "ral.";

/// Compiled by `media-manifest`, compared by `check-media`, both in build-tools.
pub const CONTRACT: u32 = 7;

/// The engine path defaults because it belongs to the image, not the session.
pub const DEFAULT_ENGINE: &str = "/usr/libexec/ral/engine";

const ZERO_PORT: &str =
    "names no port; 0 is the kernel's wildcard, not something a guest can connect to.";

/// A nonzero port and a distinct gateway inside the guest's subnet, validated once.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Net {
    port: u32,
    link: Link,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NetError {
    Port,
    Prefix(u8),
    GatewayIsAddress,
    GatewayOutside {
        gateway: Ipv4Addr,
        address: Ipv4Addr,
        prefix: u8,
    },
}

impl fmt::Display for NetError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Port => f.write_str(ZERO_PORT),
            Self::Prefix(prefix) => write!(
                f,
                "names /{prefix} as the prefix length; it must be a whole number from 0 to 32.",
            ),
            Self::GatewayIsAddress => f.write_str(
                "names the guest's own address as the gateway; a gateway must be a different host on the subnet.",
            ),
            Self::GatewayOutside {
                gateway,
                address,
                prefix,
            } => write!(
                f,
                "names a gateway, {gateway}, that is not inside {address}/{prefix}; the guest could never route to it. Fix the prefix or the gateway.",
            ),
        }
    }
}

impl Net {
    /// # Errors
    /// Refuses port zero, a prefix above 32, or a gateway equal to or outside the guest's address/subnet.
    pub const fn new(port: u32, link: Link) -> Result<Self, NetError> {
        if port == 0 {
            return Err(NetError::Port);
        }
        if link.prefix > 32 {
            return Err(NetError::Prefix(link.prefix));
        }
        if link.gateway.to_bits() == link.address.to_bits() {
            return Err(NetError::GatewayIsAddress);
        }
        let mask = netmask(link.prefix).to_bits();
        if link.gateway.to_bits() & mask != link.address.to_bits() & mask {
            return Err(NetError::GatewayOutside {
                gateway: link.gateway,
                address: link.address,
                prefix: link.prefix,
            });
        }
        Ok(Self { port, link })
    }

    pub const STANDARD: Self = match Self::new(ports::NET, LINK) {
        Ok(net) => net,
        Err(_) => panic!("guest_abi::link::LINK is not routable"),
    };

    pub const fn port(&self) -> u32 {
        self.port
    }

    pub const fn link(&self) -> Link {
        self.link
    }

    pub const fn netmask(&self) -> Ipv4Addr {
        netmask(self.link.prefix)
    }
}

/// `/0` is special-cased to avoid shifting a `u32` by its own width.
const fn netmask(prefix: u8) -> Ipv4Addr {
    Ipv4Addr::from_bits(if prefix == 0 {
        0
    } else {
        u32::MAX << (32 - prefix)
    })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Boot {
    /// The host's control port; its connection becomes the engine's protocol socket.
    pub port: u32,
    /// Host Unix seconds; the guest's clock is untrusted until these are applied.
    pub epoch: i64,
    pub engine: String,
    pub net: Option<Net>,
}

impl Boot {
    /// # Errors
    /// Refuses missing, unknown, valueless or invalid `ral.` settings with a remedy.
    pub fn read(cmdline: &str) -> Result<Self, String> {
        let (mut port, mut epoch, mut engine, mut net) = (None, None, None, None);
        let mut addressed_to_us = false;

        for word in cmdline.split_ascii_whitespace() {
            let Some(setting) = word.strip_prefix(PREFIX) else {
                continue;
            };
            addressed_to_us = true;
            let (key, value) = setting.split_once('=').ok_or_else(|| {
                format!(
                    "the kernel command line carries `{word}`, which names no value. \
                     Every ral setting is spelled `{PREFIX}<key>=<value>`."
                )
            })?;
            match key {
                "port" => port = Some(parse_port(value)?),
                "epoch" => epoch = Some(parse_epoch(value)?),
                "engine" => engine = Some(validate_engine(value)?),
                "net" => net = Some(parse_net(value)?),
                _ => {
                    return Err(format!(
                        "the kernel command line carries `{PREFIX}{key}=…`, which ral-guest \
                         does not understand. The settings it knows are {PREFIX}port, \
                         {PREFIX}epoch, {PREFIX}engine, and {PREFIX}net."
                    ));
                }
            }
        }

        if !addressed_to_us {
            return Err(format!(
                "this kernel was not booted by a ral virtual-machine manager: its command line \
                 carries no `{PREFIX}` settings at all. ral-guest is the init of a synod or \
                 exarch guest and has nothing to do here."
            ));
        }

        Ok(Self {
            port: port.ok_or_else(|| {
                format!(
                    "the boot is missing `{PREFIX}port=<port>`, the host's vsock port for the \
                     control plane. There is no safe default: a guessed port would leave the \
                     engine waiting on a connection nobody is listening for."
                )
            })?,
            epoch: epoch.ok_or_else(|| {
                format!(
                    "the boot is missing `{PREFIX}epoch=<seconds>`, the host's wall clock at \
                     boot. The guest has no real-time clock, so without it every file it writes \
                     would be stamped 1970."
                )
            })?,
            engine: engine.unwrap_or_else(|| DEFAULT_ENGINE.to_string()),
            net,
        })
    }
}

/// The single command-line writer for both hypervisor backends.
pub fn command_line(boot: &Boot, console: &str) -> String {
    use std::fmt::Write as _;

    let mut line = format!(
        "console={console} {PREFIX}port={} {PREFIX}epoch={}",
        boot.port, boot.epoch
    );
    if boot.engine != DEFAULT_ENGINE {
        let _ = write!(line, " {PREFIX}engine={}", boot.engine);
    }
    if let Some(net) = &boot.net {
        let link = net.link();
        let _ = write!(
            line,
            " {PREFIX}net={},{}/{},{}",
            net.port(),
            link.address,
            link.prefix,
            link.gateway
        );
    }
    line
}

fn parse_port(value: &str) -> Result<u32, String> {
    match value.parse::<u32>() {
        Ok(0) => Err(format!("`{PREFIX}port=0` {ZERO_PORT}")),
        Ok(port) => Ok(port),
        Err(err) => Err(format!(
            "`{PREFIX}port={value}` is not a vsock port number: {err}."
        )),
    }
}

fn parse_net(value: &str) -> Result<Net, String> {
    let bad = || {
        format!(
            "`{PREFIX}net={value}` is not `<port>,<address>/<prefix>,<gateway>`: the host's \
             vsock port for the net wire, the guest's address in CIDR notation, and the \
             gateway, joined by commas, e.g. `1730,10.0.2.15/24,10.0.2.2`."
        )
    };
    let mut parts = value.splitn(3, ',');
    let (Some(port), Some(cidr), Some(gateway)) = (parts.next(), parts.next(), parts.next()) else {
        return Err(bad());
    };
    let port = port
        .parse()
        .map_err(|err| format!("`{PREFIX}net={value}` names `{port}` as the vsock port: {err}."))?;
    let (address, prefix) = cidr.split_once('/').ok_or_else(bad)?;
    let address: Ipv4Addr = address.parse().map_err(|err| {
        format!("`{PREFIX}net={value}` names `{address}` as the guest's address: {err}.")
    })?;
    let prefix: u8 = prefix.parse().map_err(|err| {
        format!(
            "`{PREFIX}net={value}` names `{prefix}` as the prefix length: {err}; it must be a \
             whole number from 0 to 32."
        )
    })?;
    let gateway: Ipv4Addr = gateway
        .parse()
        .map_err(|err| format!("`{PREFIX}net={value}` names `{gateway}` as the gateway: {err}."))?;
    Net::new(
        port,
        Link {
            address,
            prefix,
            gateway,
        },
    )
    .map_err(|e| format!("`{PREFIX}net={value}` {e}"))
}

fn parse_epoch(value: &str) -> Result<i64, String> {
    match value.parse::<i64>() {
        Ok(epoch) if epoch < 0 => Err(format!(
            "`{PREFIX}epoch={value}` is before 1970. The host's clock is meant to be handed over \
             as whole seconds since the Unix epoch."
        )),
        Ok(epoch) => Ok(epoch),
        Err(err) => Err(format!(
            "`{PREFIX}epoch={value}` is not a count of seconds since the Unix epoch: {err}."
        )),
    }
}

fn validate_engine(value: &str) -> Result<String, String> {
    if value.starts_with('/') {
        return Ok(value.to_string());
    }
    Err(format!(
        "`{PREFIX}engine={value}` is not an absolute path. ral-guest runs before anything has a \
         meaningful working directory, so the engine must be named from the root."
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_netmask_covers_its_prefix_across_octets() {
        assert_eq!(netmask(0), Ipv4Addr::UNSPECIFIED);
        assert_eq!(netmask(17), Ipv4Addr::new(255, 255, 128, 0));
        assert_eq!(netmask(32), Ipv4Addr::BROADCAST);
    }

    #[test]
    fn a_gateway_is_another_address_in_the_links_subnet() {
        let address = Ipv4Addr::new(10, 0, 2, 15);
        let net = |prefix, gateway| {
            let link = Link {
                address,
                prefix,
                gateway,
            };
            Net::new(1730, link).err()
        };
        let next = Ipv4Addr::new(10, 0, 2, 16);
        let beyond = Ipv4Addr::new(10, 0, 3, 2);
        let outside = |prefix, gateway| {
            Some(NetError::GatewayOutside {
                gateway,
                address,
                prefix,
            })
        };
        assert_eq!(net(24, next), None);
        assert_eq!(net(24, beyond), outside(24, beyond));
        assert_eq!(net(32, address), Some(NetError::GatewayIsAddress));
        assert_eq!(net(32, next), outside(32, next));
    }

    #[test]
    fn a_command_line_reads_back_and_takes_the_default_engine() {
        let bare = Boot {
            port: 1729,
            epoch: 1_771_200_000,
            engine: DEFAULT_ENGINE.into(),
            net: None,
        };
        let minimal = "console=ttyS0 ral.port=1 ral.epoch=1771200000 ral.port=1729";
        assert_eq!(Boot::read(minimal), Ok(bare.clone()), "the last value wins");
        let link = Link {
            address: Ipv4Addr::new(10, 0, 2, 15),
            prefix: 24,
            gateway: Ipv4Addr::new(10, 0, 2, 2),
        };
        let networked = Boot {
            port: bare.port,
            epoch: bare.epoch,
            engine: "/opt/ral/engine".into(),
            net: Some(Net::new(1730, link).unwrap()),
        };
        for boot in [bare, networked] {
            let rendered = command_line(&boot, "hvc0");
            assert_eq!(Boot::read(&rendered), Ok(boot), "{rendered}");
        }
    }

    #[test]
    fn a_command_line_it_cannot_take_is_refused_saying_why() {
        for (line, why) in [
            (
                "console=ttyAMA0 root=/dev/vda",
                &["not booted by a ral virtual-machine manager"][..],
            ),
            (
                "ral.port=1 ral.epoch=0 ral.netowrk=on",
                &[
                    "does not understand",
                    "ral.port",
                    "ral.epoch",
                    "ral.engine",
                    "ral.net",
                ],
            ),
            ("ral.quiet", &["names no value"]),
            ("ral.port=0 ral.epoch=0", &["wildcard", "ral.port=0"]),
            (
                "ral.port=1 ral.epoch=0 ral.net=0,10.0.2.15/24,10.0.2.2",
                &["wildcard", "ral.net=0,"],
            ),
            ("ral.port=1 ral.epoch=-1", &["before 1970"]),
            (
                "ral.port=1 ral.epoch=0 ral.engine=engine",
                &["absolute path"],
            ),
            ("ral.port=1 ral.epoch=0 ral.net=1730,10.0.2.15/24", &[]),
            (
                "ral.port=1 ral.epoch=0 ral.net=1730,no-address/24,10.0.2.2",
                &[],
            ),
            (
                "ral.port=1 ral.epoch=0 ral.net=1730,10.0.2.15/99,10.0.2.2",
                &[],
            ),
            (
                "ral.port=1 ral.epoch=0 ral.net=1730,10.0.2.15/24,no-gateway",
                &[],
            ),
            (
                "ral.port=1 ral.epoch=0 ral.net=1730,10.0.2.15/24,10.0.3.2",
                &[],
            ),
        ] {
            let refusal = Boot::read(line).unwrap_err();
            for part in why {
                assert!(refusal.contains(part), "{line}: {refusal}");
            }
        }
    }
}
