//! Multipath TCP (`IPPROTO_MPTCP`, Linux 5.6+) listening sockets.
//!
//! Off by default (`Mptcp::Off`). Setting `--mptcp` / `SKYZEN_MPTCP` switches the native TCP
//! listeners to create `IPPROTO_MPTCP` sockets through `zenpath::mptcp::linux::create_socket`
//! while preserving per-core `SO_REUSEPORT`, connection steering, busy-poll options, and
//! `FromStd::tcp_listener` adoption. Linux `IPPROTO_MPTCP` listeners accept both MPTCP and
//! standard single-path TCP clients transparently.
//!
//! [`Mptcp::Auto`] uses `IPPROTO_MPTCP` when the Linux kernel supports it and falls back to
//! standard TCP otherwise. [`Mptcp::On`] refuses to start off Linux, on a unix socket, under a
//! serverless host, or on a Linux kernel without `IPPROTO_MPTCP`.

use core::{fmt, str::FromStr};

use super::ListenAddr;

/// Whether TCP listeners accept Multipath TCP (`IPPROTO_MPTCP`, Linux 5.6+).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Mptcp {
    /// Standard single-path TCP (default).
    #[default]
    Off,
    /// Use `IPPROTO_MPTCP` when the Linux kernel supports it, falling back to standard TCP
    /// elsewhere or on kernels without MPTCP.
    Auto,
    /// Require `IPPROTO_MPTCP`; refuse to start where it cannot be created.
    On,
}

impl FromStr for Mptcp {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "off" | "false" | "0" => Ok(Self::Off),
            "auto" | "preferred" => Ok(Self::Auto),
            "on" | "required" | "true" | "1" => Ok(Self::On),
            other => Err(format!(
                "`{other}` is not an MPTCP mode; use `off`, `auto` or `on`"
            )),
        }
    }
}

#[cfg(target_os = "linux")]
impl Mptcp {
    /// Converts this mode into the `zenpath::MptcpPolicy` for Linux listener creation, or `None`
    /// when standard TCP should be used.
    #[must_use]
    pub(super) const fn policy(self) -> Option<zenpath::MptcpPolicy> {
        match self {
            Self::Off => None,
            Self::Auto => Some(zenpath::MptcpPolicy::Preferred(
                zenpath::MultipathService::Handover,
            )),
            Self::On => Some(zenpath::MptcpPolicy::Required(
                zenpath::MultipathService::Handover,
            )),
        }
    }
}

/// Why MPTCP listening sockets cannot be used.
#[derive(Debug)]
pub(super) enum MptcpError {
    /// Forced on, but `IPPROTO_MPTCP` listeners are Linux-only.
    #[cfg(not(target_os = "linux"))]
    NotLinux,
    /// Forced on, but the listener is a unix socket.
    #[cfg(target_os = "linux")]
    NotTcp,
    /// Forced on, but this platform's host owns the sockets.
    NotServer,
}

impl fmt::Display for MptcpError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        const ASKED: &str = "MPTCP is required (--mptcp or SKYZEN_MPTCP=on)";
        match self {
            #[cfg(not(target_os = "linux"))]
            Self::NotLinux => write!(
                f,
                "{ASKED}, but only Linux supports IPPROTO_MPTCP listeners"
            ),
            #[cfg(target_os = "linux")]
            Self::NotTcp => write!(f, "{ASKED}, but the listener is a unix socket"),
            Self::NotServer => write!(
                f,
                "{ASKED}, but this platform owns the listening sockets; unset it or run where it \
                 applies"
            ),
        }
    }
}

impl std::error::Error for MptcpError {}

/// Whether a start on `addr` can honor `mptcp`.
pub(super) const fn check(mptcp: Mptcp, addr: &ListenAddr) -> Result<(), MptcpError> {
    if !matches!(mptcp, Mptcp::On) {
        return Ok(());
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = addr;
        Err(MptcpError::NotLinux)
    }
    #[cfg(target_os = "linux")]
    match addr {
        ListenAddr::Tcp(_) => Ok(()),
        ListenAddr::Unix(_) => Err(MptcpError::NotTcp),
    }
}

#[cfg(test)]
mod tests {
    use super::{check, Mptcp, MptcpError};
    use crate::runtime::native::ListenAddr;

    #[test]
    fn parses_valid_modes_and_rejects_unknown_ones() {
        assert_eq!("off".parse::<Mptcp>().unwrap(), Mptcp::Off);
        assert_eq!("false".parse::<Mptcp>().unwrap(), Mptcp::Off);
        assert_eq!("0".parse::<Mptcp>().unwrap(), Mptcp::Off);
        assert_eq!("auto".parse::<Mptcp>().unwrap(), Mptcp::Auto);
        assert_eq!("preferred".parse::<Mptcp>().unwrap(), Mptcp::Auto);
        assert_eq!("on".parse::<Mptcp>().unwrap(), Mptcp::On);
        assert_eq!("required".parse::<Mptcp>().unwrap(), Mptcp::On);
        assert_eq!("true".parse::<Mptcp>().unwrap(), Mptcp::On);
        assert_eq!("1".parse::<Mptcp>().unwrap(), Mptcp::On);
        assert!("bogus".parse::<Mptcp>().is_err());
    }

    #[test]
    fn off_and_auto_are_never_refused() {
        let tcp = ListenAddr::Tcp("127.0.0.1:0".parse().unwrap());
        assert!(check(Mptcp::Off, &tcp).is_ok());
        assert!(check(Mptcp::Auto, &tcp).is_ok());
    }

    #[cfg(not(target_os = "linux"))]
    #[test]
    fn required_mptcp_off_linux_is_refused() {
        let tcp = ListenAddr::Tcp("127.0.0.1:0".parse().unwrap());
        let error = check(Mptcp::On, &tcp).expect_err("not Linux");
        assert!(matches!(error, MptcpError::NotLinux), "{error}");
        assert!(error.to_string().contains("only Linux"), "{error}");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn required_mptcp_on_unix_socket_is_refused() {
        let tcp = ListenAddr::Tcp("127.0.0.1:0".parse().unwrap());
        assert!(check(Mptcp::On, &tcp).is_ok());
        let unix = ListenAddr::Unix("/run/app.sock".into());
        let error = check(Mptcp::On, &unix).expect_err("unix socket");
        assert!(matches!(error, MptcpError::NotTcp), "{error}");
    }
}
