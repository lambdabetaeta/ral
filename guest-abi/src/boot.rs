//! Session configuration arrives once through whitespace-separated `ral.` kernel words.
//! Non-`ral.` words are ignored; repeated keys take their last value.
//! Unknown or valueless `ral.` keys are refused.

pub const PREFIX: &str = "ral.";

/// Compiled by `media-manifest`, compared by `check-media`, both in build-tools.
pub const CONTRACT: u32 = 8;

/// The engine path defaults because it belongs to the image, not the session.
pub const DEFAULT_ENGINE: &str = "/usr/libexec/ral/engine";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Boot {
    /// The host's control port; its connection becomes the engine's protocol socket.
    pub port: u32,
    /// Host Unix seconds; the guest's clock is untrusted until these are applied.
    pub epoch: i64,
    pub engine: String,
}

impl Boot {
    /// # Errors
    /// Refuses missing, unknown, valueless or invalid `ral.` settings with a remedy.
    pub fn read(cmdline: &str) -> Result<Self, String> {
        let (mut port, mut epoch, mut engine) = (None, None, None);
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
                _ => {
                    return Err(format!(
                        "the kernel command line carries `{PREFIX}{key}=…`, which ral-guest \
                         does not understand. The settings it knows are {PREFIX}port, \
                         {PREFIX}epoch and {PREFIX}engine."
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
    line
}

fn parse_port(value: &str) -> Result<u32, String> {
    match value.parse::<u32>() {
        Ok(0) => Err(format!(
            "`{PREFIX}port=0` names no port; 0 is the kernel's wildcard, not something a guest \
             can connect to."
        )),
        Ok(port) => Ok(port),
        Err(err) => Err(format!(
            "`{PREFIX}port={value}` is not a vsock port number: {err}."
        )),
    }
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
    fn a_command_line_reads_back_and_takes_the_default_engine() {
        let bare = Boot {
            port: 1729,
            epoch: 1_771_200_000,
            engine: DEFAULT_ENGINE.into(),
        };
        let minimal = "console=ttyS0 ral.port=1 ral.epoch=1771200000 ral.port=1729";
        assert_eq!(Boot::read(minimal), Ok(bare.clone()), "the last value wins");
        let elsewhere = Boot {
            engine: "/opt/ral/engine".into(),
            ..bare
        };
        for boot in [bare, elsewhere] {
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
                &["does not understand", "ral.port", "ral.epoch", "ral.engine"],
            ),
            ("ral.quiet", &["names no value"]),
            ("ral.port=0 ral.epoch=0", &["wildcard", "ral.port=0"]),
            ("ral.port=1 ral.epoch=-1", &["before 1970"]),
            (
                "ral.port=1 ral.epoch=0 ral.engine=engine",
                &["absolute path"],
            ),
        ] {
            let refusal = Boot::read(line).unwrap_err();
            for part in why {
                assert!(refusal.contains(part), "{line}: {refusal}");
            }
        }
    }
}
