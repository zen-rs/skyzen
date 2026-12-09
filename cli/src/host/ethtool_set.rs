//! Direct ethtool generic-netlink write requests (`ETHTOOL_MSG_FEATURES_SET` and
//! `ETHTOOL_MSG_RINGS_SET`).
//!
//! `ethtool` 0.4.0 reads features and rings and opens the generic netlink connection, but only
//! wraps pause and channel writes. This module encodes and decodes the two remaining write
//! messages directly over `netlink-packet-core` and `netlink-packet-generic`, sending them on
//! `ethtool::EthtoolHandle`'s underlying `GenetlinkHandle`.
//!
//! Wire encoding and reply parsing live outside `#[cfg(target_os = "linux")]` so unit tests check
//! the exact netlink wire bytes on every host OS; only the socket operations are Linux-only.

use crate::error::{bail, CliError, Result};
use netlink_packet_core::{
    parse_string, parse_u32, DecodeError, Emitable, ErrorContext as _, Nla, NlasIterator,
    ParseableParametrized, NLA_F_NESTED,
};
use netlink_packet_generic::{GenlFamily, GenlHeader};

/// Generic netlink family name (`ETHTOOL_GENL_NAME` in `include/uapi/linux/ethtool_netlink.h`).
const ETHTOOL_GENL_NAME: &str = "ethtool";
/// Generic netlink family version (`ETHTOOL_GENL_VERSION` in `include/uapi/linux/ethtool_netlink.h`).
const ETHTOOL_GENL_VERSION: u8 = 1;

/// Maximum interface name length including the trailing NUL (`ALTIFNAMSIZ` in
/// `include/uapi/linux/if.h`).
const ALTIFNAMSIZ: usize = 128;

/// `ETHTOOL_MSG_FEATURES_SET` (user -> kernel) and `ETHTOOL_MSG_FEATURES_SET_REPLY`
/// (kernel -> user) in `include/uapi/linux/ethtool_netlink.h`.
const ETHTOOL_MSG_FEATURES_SET: u8 = 12;
/// `ETHTOOL_MSG_RINGS_SET` in `include/uapi/linux/ethtool_netlink.h`.
const ETHTOOL_MSG_RINGS_SET: u8 = 16;

/// `ETHTOOL_A_HEADER_DEV_NAME` in `include/uapi/linux/ethtool_netlink.h`.
const ETHTOOL_A_HEADER_DEV_NAME: u16 = 2;

/// `ETHTOOL_A_FEATURES_HEADER` in `include/uapi/linux/ethtool_netlink.h`.
const ETHTOOL_A_FEATURES_HEADER: u16 = 1;
/// `ETHTOOL_A_FEATURES_WANTED` in `include/uapi/linux/ethtool_netlink.h`.
const ETHTOOL_A_FEATURES_WANTED: u16 = 3;

/// `ETHTOOL_A_BITSET_NOMASK` in `include/uapi/linux/ethtool_netlink.h`.
const ETHTOOL_A_BITSET_NOMASK: u16 = 1;
/// `ETHTOOL_A_BITSET_SIZE` in `include/uapi/linux/ethtool_netlink.h`.
const ETHTOOL_A_BITSET_SIZE: u16 = 2;
/// `ETHTOOL_A_BITSET_BITS` in `include/uapi/linux/ethtool_netlink.h`.
const ETHTOOL_A_BITSET_BITS: u16 = 3;
/// `ETHTOOL_A_BITSET_VALUE` in `include/uapi/linux/ethtool_netlink.h`.
const ETHTOOL_A_BITSET_VALUE: u16 = 4;

/// `ETHTOOL_A_BITSET_BITS_BIT` in `include/uapi/linux/ethtool_netlink.h`.
const ETHTOOL_A_BITSET_BITS_BIT: u16 = 1;

/// `ETHTOOL_A_BITSET_BIT_INDEX` in `include/uapi/linux/ethtool_netlink.h`.
const ETHTOOL_A_BITSET_BIT_INDEX: u16 = 1;
/// `ETHTOOL_A_BITSET_BIT_NAME` in `include/uapi/linux/ethtool_netlink.h`.
const ETHTOOL_A_BITSET_BIT_NAME: u16 = 2;
/// `ETHTOOL_A_BITSET_BIT_VALUE` in `include/uapi/linux/ethtool_netlink.h`.
const ETHTOOL_A_BITSET_BIT_VALUE: u16 = 3;

/// `ETHTOOL_A_RINGS_HEADER` in `include/uapi/linux/ethtool_netlink.h`.
const ETHTOOL_A_RINGS_HEADER: u16 = 1;
/// `ETHTOOL_A_RINGS_TCP_DATA_SPLIT` in `include/uapi/linux/ethtool_netlink.h`.
const ETHTOOL_A_RINGS_TCP_DATA_SPLIT: u16 = 11;

/// `ETHTOOL_TCP_DATA_SPLIT_DISABLED` in `include/uapi/linux/ethtool.h`.
pub const ETHTOOL_TCP_DATA_SPLIT_DISABLED: u8 = 1;
/// `ETHTOOL_TCP_DATA_SPLIT_ENABLED` in `include/uapi/linux/ethtool.h`.
pub const ETHTOOL_TCP_DATA_SPLIT_ENABLED: u8 = 2;

/// One named bit in an ethtool verbose feature bitset.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FeatureBit {
    /// Kernel bit index (`ETHTOOL_A_BITSET_BIT_INDEX`).
    pub index: u32,
    /// Feature name (`ETHTOOL_A_BITSET_BIT_NAME`), as `ethtool -k` prints it.
    pub name: String,
    /// Whether the bit is set (`ETHTOOL_A_BITSET_BIT_VALUE`, or always true for `nomask`).
    pub value: bool,
}

/// Generic netlink payload for `ETHTOOL_MSG_FEATURES_SET` (request and reply).
///
/// In a request, `wanted` carries the feature bits to change with a mask so untouched features keep
/// their state. In the kernel's `ETHTOOL_MSG_FEATURES_SET_REPLY`, `wanted` carries only the
/// requested bits whose state still differs after the driver ran (empty when every requested change
/// took effect).
#[derive(Debug, Clone, PartialEq, Eq)]
struct FeatureSetMessage {
    iface_name: Option<String>,
    bitset_size: u32,
    wanted: Vec<FeatureBit>,
}

/// Generic netlink payload for `ETHTOOL_MSG_RINGS_SET` changing `tcp-data-split`.
#[derive(Debug, Clone, PartialEq, Eq)]
struct RingSetMessage {
    iface_name: String,
    tcp_data_split: u8,
}

/// Round `len` up to the 4-byte netlink attribute alignment (`NLA_ALIGNTO`).
const fn align4(len: usize) -> usize {
    (len + 3) & !3
}

/// Wire size of an NLA whose payload is `value_len` bytes, including header and padding.
const fn nla_len(value_len: usize) -> usize {
    align4(value_len) + 4
}

/// Validate an interface name before putting it into `ETHTOOL_A_HEADER_DEV_NAME`.
fn validate_iface_name(iface_name: &str) -> Result<()> {
    if iface_name.is_empty() || iface_name.len() >= ALTIFNAMSIZ || iface_name.contains('\0') {
        bail!("`{iface_name}` is not a valid interface name");
    }
    Ok(())
}

/// Build an `ETHTOOL_MSG_FEATURES_SET` request for one `feature` on `iface_name`.
///
/// Resolves `feature` against the interface's changeable bitset (`ETHTOOL_A_FEATURES_HW`), just as
/// `ethtool -K` does, failing early on an unknown or fixed feature before sending anything.
fn build_feature_set(
    iface_name: &str,
    bitset_size: u32,
    changeable: &[FeatureBit],
    feature: &str,
    enable: bool,
) -> Result<FeatureSetMessage> {
    validate_iface_name(iface_name)?;
    let bit = changeable
        .iter()
        .find(|bit| !feature.is_empty() && bit.name == feature && bit.value)
        .ok_or_else(|| {
            CliError::message(format!(
                "`{feature}` is not a feature `{iface_name}` can change"
            ))
        })?;
    Ok(FeatureSetMessage {
        iface_name: Some(iface_name.to_owned()),
        bitset_size,
        wanted: vec![FeatureBit {
            index: bit.index,
            name: bit.name.clone(),
            value: enable,
        }],
    })
}

/// Build an `ETHTOOL_MSG_RINGS_SET` request toggling `ETHTOOL_A_RINGS_TCP_DATA_SPLIT`.
fn build_data_split_set(iface_name: &str, enable: bool) -> Result<RingSetMessage> {
    validate_iface_name(iface_name)?;
    Ok(RingSetMessage {
        iface_name: iface_name.to_owned(),
        tcp_data_split: if enable {
            ETHTOOL_TCP_DATA_SPLIT_ENABLED
        } else {
            ETHTOOL_TCP_DATA_SPLIT_DISABLED
        },
    })
}

/// A flag NLA (zero-length payload).
#[derive(Debug)]
struct FlagNla(u16);

impl Nla for FlagNla {
    fn value_len(&self) -> usize {
        0
    }

    fn kind(&self) -> u16 {
        self.0
    }

    fn emit_value(&self, _buffer: &mut [u8]) {}
}

/// A single-byte (`u8`) NLA.
#[derive(Debug)]
struct U8Nla(u16, u8);

impl Nla for U8Nla {
    fn value_len(&self) -> usize {
        1
    }

    fn kind(&self) -> u16 {
        self.0
    }

    fn emit_value(&self, buffer: &mut [u8]) {
        buffer[0] = self.1;
    }
}

/// A native-endian `u32` NLA.
#[derive(Debug)]
struct U32Nla(u16, u32);

impl Nla for U32Nla {
    fn value_len(&self) -> usize {
        4
    }

    fn kind(&self) -> u16 {
        self.0
    }

    fn emit_value(&self, buffer: &mut [u8]) {
        buffer[..4].copy_from_slice(&self.1.to_ne_bytes());
    }
}

/// A NUL-terminated string NLA.
#[derive(Debug)]
struct NulStrNla<'a>(u16, &'a str);

impl Nla for NulStrNla<'_> {
    fn value_len(&self) -> usize {
        self.1.len() + 1
    }

    fn kind(&self) -> u16 {
        self.0
    }

    fn emit_value(&self, buffer: &mut [u8]) {
        buffer[..self.1.len()].copy_from_slice(self.1.as_bytes());
        buffer[self.1.len()] = 0;
    }
}

/// Nested `ETHTOOL_A_*_HEADER` containing `ETHTOOL_A_HEADER_DEV_NAME` when present.
#[derive(Debug)]
struct DevHeaderNla<'a>(u16, Option<&'a str>);

impl Nla for DevHeaderNla<'_> {
    fn value_len(&self) -> usize {
        self.1.map_or(0, |name| {
            NulStrNla(ETHTOOL_A_HEADER_DEV_NAME, name).buffer_len()
        })
    }

    fn kind(&self) -> u16 {
        self.0 | NLA_F_NESTED
    }

    fn emit_value(&self, buffer: &mut [u8]) {
        if let Some(name) = self.1 {
            NulStrNla(ETHTOOL_A_HEADER_DEV_NAME, name).emit(buffer);
        }
    }
}

/// One nested `ETHTOOL_A_BITSET_BITS_BIT` entry of a masked verbose bitset.
#[derive(Debug)]
struct MaskedBitNla<'a>(&'a FeatureBit);

impl Nla for MaskedBitNla<'_> {
    fn value_len(&self) -> usize {
        let mut len = nla_len(4) + nla_len(self.0.name.len() + 1);
        if self.0.value {
            len += nla_len(0);
        }
        len
    }

    fn kind(&self) -> u16 {
        ETHTOOL_A_BITSET_BITS_BIT | NLA_F_NESTED
    }

    fn emit_value(&self, buffer: &mut [u8]) {
        let index = U32Nla(ETHTOOL_A_BITSET_BIT_INDEX, self.0.index);
        let name = NulStrNla(ETHTOOL_A_BITSET_BIT_NAME, &self.0.name);
        let mut offset = 0;
        index.emit(&mut buffer[offset..]);
        offset += index.buffer_len();
        name.emit(&mut buffer[offset..]);
        offset += name.buffer_len();
        if self.0.value {
            FlagNla(ETHTOOL_A_BITSET_BIT_VALUE).emit(&mut buffer[offset..]);
        }
    }
}

/// Nested `ETHTOOL_A_BITSET_BITS` holding masked verbose bit entries.
#[derive(Debug)]
struct MaskedBitsNla<'a>(&'a [FeatureBit]);

impl Nla for MaskedBitsNla<'_> {
    fn value_len(&self) -> usize {
        self.0
            .iter()
            .map(|bit| MaskedBitNla(bit).buffer_len())
            .sum()
    }

    fn kind(&self) -> u16 {
        ETHTOOL_A_BITSET_BITS | NLA_F_NESTED
    }

    fn emit_value(&self, buffer: &mut [u8]) {
        let mut offset = 0;
        for bit in self.0 {
            let entry = MaskedBitNla(bit);
            entry.emit(&mut buffer[offset..]);
            offset += entry.buffer_len();
        }
    }
}

/// Nested `ETHTOOL_A_FEATURES_WANTED` carrying a masked verbose bitset.
#[derive(Debug)]
struct WantedBitsetNla<'a> {
    size: u32,
    bits: &'a [FeatureBit],
}

impl Nla for WantedBitsetNla<'_> {
    fn value_len(&self) -> usize {
        nla_len(4) + MaskedBitsNla(self.bits).buffer_len()
    }

    fn kind(&self) -> u16 {
        ETHTOOL_A_FEATURES_WANTED | NLA_F_NESTED
    }

    fn emit_value(&self, buffer: &mut [u8]) {
        let size = U32Nla(ETHTOOL_A_BITSET_SIZE, self.size);
        size.emit(buffer);
        MaskedBitsNla(self.bits).emit(&mut buffer[size.buffer_len()..]);
    }
}

impl GenlFamily for FeatureSetMessage {
    fn family_name() -> &'static str {
        ETHTOOL_GENL_NAME
    }

    fn version(&self) -> u8 {
        ETHTOOL_GENL_VERSION
    }

    fn command(&self) -> u8 {
        ETHTOOL_MSG_FEATURES_SET
    }
}

impl Emitable for FeatureSetMessage {
    fn buffer_len(&self) -> usize {
        let header = DevHeaderNla(ETHTOOL_A_FEATURES_HEADER, self.iface_name.as_deref());
        let wanted = WantedBitsetNla {
            size: self.bitset_size,
            bits: &self.wanted,
        };
        header.buffer_len() + wanted.buffer_len()
    }

    fn emit(&self, buffer: &mut [u8]) {
        let header = DevHeaderNla(ETHTOOL_A_FEATURES_HEADER, self.iface_name.as_deref());
        let wanted = WantedBitsetNla {
            size: self.bitset_size,
            bits: &self.wanted,
        };
        header.emit(buffer);
        wanted.emit(&mut buffer[header.buffer_len()..]);
    }
}

impl ParseableParametrized<[u8], GenlHeader> for FeatureSetMessage {
    fn parse_with_param(buffer: &[u8], header: GenlHeader) -> Result<Self, DecodeError> {
        if header.cmd != ETHTOOL_MSG_FEATURES_SET {
            return Err(DecodeError::from(format!(
                "unexpected ethtool reply command {} for ETHTOOL_MSG_FEATURES_SET",
                header.cmd
            )));
        }
        let mut iface_name = None;
        let mut bitset_size = 0;
        let mut wanted = Vec::new();
        for nla in NlasIterator::new(buffer) {
            let nla = nla.context("invalid NLA in ETHTOOL_MSG_FEATURES_SET reply")?;
            match nla.kind() {
                ETHTOOL_A_FEATURES_HEADER => {
                    iface_name = parse_header_dev_name(nla.value())?;
                }
                ETHTOOL_A_FEATURES_WANTED => {
                    let (size, bits) = parse_verbose_bitset(nla.value())?;
                    bitset_size = size;
                    wanted.extend(bits);
                }
                _ => {}
            }
        }
        Ok(Self {
            iface_name,
            bitset_size,
            wanted,
        })
    }
}

/// Extract `ETHTOOL_A_HEADER_DEV_NAME` from a nested ethtool header attribute.
fn parse_header_dev_name(payload: &[u8]) -> Result<Option<String>, DecodeError> {
    let mut name = None;
    for nla in NlasIterator::new(payload) {
        let nla = nla.context("invalid NLA in ETHTOOL_A_FEATURES_HEADER")?;
        if nla.kind() == ETHTOOL_A_HEADER_DEV_NAME {
            name =
                Some(parse_string(nla.value()).context("invalid ETHTOOL_A_HEADER_DEV_NAME value")?);
        }
    }
    Ok(name)
}

/// Parse a verbose `ETHTOOL_A_FEATURES_WANTED` bitset, refusing compact bitsets.
fn parse_verbose_bitset(payload: &[u8]) -> Result<(u32, Vec<FeatureBit>), DecodeError> {
    let mut nomask = false;
    let mut size = 0;
    let mut bits = None;
    let mut compact = false;
    for nla in NlasIterator::new(payload) {
        let nla = nla.context("invalid NLA in ETHTOOL_A_FEATURES_WANTED bitset")?;
        match nla.kind() {
            ETHTOOL_A_BITSET_NOMASK => nomask = true,
            ETHTOOL_A_BITSET_SIZE => {
                size = parse_u32(nla.value()).context("invalid ETHTOOL_A_BITSET_SIZE value")?;
            }
            ETHTOOL_A_BITSET_BITS => {
                bits = Some(parse_bitset_bits(nla.value())?);
            }
            ETHTOOL_A_BITSET_VALUE => compact = true,
            _ => {}
        }
    }
    match (bits, compact) {
        (Some(mut bits), _) => {
            if nomask {
                for bit in &mut bits {
                    bit.value = true;
                }
            }
            Ok((size, bits))
        }
        (None, true) => Err(DecodeError::from(
            "kernel returned compact ETHTOOL_A_FEATURES_WANTED bitset, which was not requested",
        )),
        (None, false) => Err(DecodeError::from(
            "invalid ETHTOOL_A_FEATURES_WANTED bitset: neither BITS nor VALUE",
        )),
    }
}

/// Parse `ETHTOOL_A_BITSET_BITS` into its list of named feature bits.
fn parse_bitset_bits(payload: &[u8]) -> Result<Vec<FeatureBit>, DecodeError> {
    let mut bits = Vec::new();
    for nla in NlasIterator::new(payload) {
        let nla = nla.context("invalid NLA in ETHTOOL_A_BITSET_BITS")?;
        if nla.kind() == ETHTOOL_A_BITSET_BITS_BIT {
            bits.push(parse_bitset_bit(nla.value())?);
        }
    }
    Ok(bits)
}

/// Parse one `ETHTOOL_A_BITSET_BITS_BIT` entry.
fn parse_bitset_bit(payload: &[u8]) -> Result<FeatureBit, DecodeError> {
    let mut index = None;
    let mut name = String::new();
    let mut value = false;
    for nla in NlasIterator::new(payload) {
        let nla = nla.context("invalid NLA in ETHTOOL_A_BITSET_BITS_BIT")?;
        match nla.kind() {
            ETHTOOL_A_BITSET_BIT_INDEX => {
                index = Some(parse_u32(nla.value()).context("invalid ETHTOOL_A_BITSET_BIT_INDEX")?);
            }
            ETHTOOL_A_BITSET_BIT_NAME => {
                name = parse_string(nla.value()).context("invalid ETHTOOL_A_BITSET_BIT_NAME")?;
            }
            ETHTOOL_A_BITSET_BIT_VALUE => value = true,
            _ => {}
        }
    }
    let index = index.ok_or_else(|| DecodeError::from("missing ETHTOOL_A_BITSET_BIT_INDEX"))?;
    Ok(FeatureBit { index, name, value })
}

impl GenlFamily for RingSetMessage {
    fn family_name() -> &'static str {
        ETHTOOL_GENL_NAME
    }

    fn version(&self) -> u8 {
        ETHTOOL_GENL_VERSION
    }

    fn command(&self) -> u8 {
        ETHTOOL_MSG_RINGS_SET
    }
}

impl Emitable for RingSetMessage {
    fn buffer_len(&self) -> usize {
        let header = DevHeaderNla(ETHTOOL_A_RINGS_HEADER, Some(&self.iface_name));
        let split = U8Nla(ETHTOOL_A_RINGS_TCP_DATA_SPLIT, self.tcp_data_split);
        header.buffer_len() + split.buffer_len()
    }

    fn emit(&self, buffer: &mut [u8]) {
        let header = DevHeaderNla(ETHTOOL_A_RINGS_HEADER, Some(&self.iface_name));
        let split = U8Nla(ETHTOOL_A_RINGS_TCP_DATA_SPLIT, self.tcp_data_split);
        header.emit(buffer);
        split.emit(&mut buffer[header.buffer_len()..]);
    }
}

impl ParseableParametrized<[u8], GenlHeader> for RingSetMessage {
    fn parse_with_param(_buffer: &[u8], header: GenlHeader) -> Result<Self, DecodeError> {
        Err(DecodeError::from(format!(
            "unexpected ethtool reply command {} for ETHTOOL_MSG_RINGS_SET",
            header.cmd
        )))
    }
}

/// Set one named ethtool feature on `nic` over `ETHTOOL_MSG_FEATURES_SET`.
///
/// Queries the interface's changeable features (`ETHTOOL_A_FEATURES_HW`) first, refusing unknown
/// or fixed features before sending anything. Returns the requested features the driver did not
/// apply (empty when the change took effect).
///
/// # Errors
///
/// Returns an error if `nic` is not a valid interface name, `feature` is not listed as changeable
/// on `nic`, opening or driving the generic netlink socket fails, or the kernel returns a netlink
/// error or unexpected reply.
#[cfg(target_os = "linux")]
pub async fn set_feature(nic: &str, feature: &str, enable: bool) -> Result<Vec<FeatureBit>> {
    use crate::error::ResultExt;
    use futures_util::StreamExt as _;
    use netlink_packet_core::{NetlinkMessage, NetlinkPayload, NLM_F_ACK, NLM_F_REQUEST};
    use netlink_packet_generic::GenlMessage;

    validate_iface_name(nic)?;
    let (connection, mut handle, _) =
        ethtool::new_connection().context("cannot open a generic netlink socket")?;
    let driver = tokio::spawn(connection);
    let result = async {
        let (bitset_size, changeable) = changeable_features(&mut handle, nic).await?;
        let msg = build_feature_set(nic, bitset_size, &changeable, feature, enable)?;
        let mut nl_msg = NetlinkMessage::from(GenlMessage::from_payload(msg));
        nl_msg.header.flags = NLM_F_REQUEST | NLM_F_ACK;

        let mut responses = std::pin::pin!(handle
            .handle
            .request(nl_msg)
            .await
            .map_err(CliError::netlink)
            .context("sending ETHTOOL_MSG_FEATURES_SET failed")?);

        let mut unapplied = Vec::new();
        while let Some(response) = responses.next().await {
            let response =
                ResultExt::context(response, "decoding ETHTOOL_MSG_FEATURES_SET reply failed")?;
            let (header, payload) = response.into_parts();
            match payload {
                NetlinkPayload::InnerMessage(reply) => unapplied.extend(reply.payload.wanted),
                NetlinkPayload::Error(err) => {
                    return Err(CliError::from(err.to_io()).context("netlink error"));
                }
                other => {
                    bail!(
                        "unexpected netlink payload in ETHTOOL_MSG_FEATURES_SET reply: {:?}",
                        NetlinkMessage::new(header, other)
                    );
                }
            }
        }
        Ok(unapplied)
    }
    .await;
    driver.abort();
    result
}

/// Query the `ETHTOOL_A_FEATURES_HW` bitset of `nic`.
#[cfg(target_os = "linux")]
async fn changeable_features(
    handle: &mut ethtool::EthtoolHandle,
    nic: &str,
) -> Result<(u32, Vec<FeatureBit>)> {
    use crate::error::ResultExt as _;
    use futures_util::StreamExt as _;

    let mut replies = std::pin::pin!(handle
        .feature()
        .get(Some(nic))
        .execute()
        .await
        .with_context(|| format!("querying changeable features of `{nic}` failed"))?);
    let mut hw = None;
    while let Some(reply) = replies.next().await {
        let reply = reply.with_context(|| format!("reading feature reply for `{nic}` failed"))?;
        for attr in reply.payload.nlas {
            if let ethtool::EthtoolAttr::Feature(ethtool::EthtoolFeatureAttr::Hw(bitset)) = attr {
                hw = Some(bitset);
            }
        }
    }
    let bitset = hw.with_context(|| {
        format!("kernel returned no ETHTOOL_A_FEATURES_HW for interface `{nic}`")
    })?;
    let ethtool::EthtoolBitsetValue::Bits(bits) = bitset.value else {
        bail!(
            "kernel returned compact ETHTOOL_A_FEATURES_HW bitset for `{nic}`, which carries no \
             feature names"
        );
    };
    let features = bits
        .into_iter()
        .map(|bit| FeatureBit {
            index: bit.index,
            name: bit.name,
            value: bitset.nomask || bit.value,
        })
        .collect();
    Ok((bitset.size, features))
}

/// Set `ETHTOOL_A_RINGS_TCP_DATA_SPLIT` on `nic` over `ETHTOOL_MSG_RINGS_SET`.
///
/// # Errors
///
/// Returns an error if `nic` is not a valid interface name, opening or driving the generic
/// netlink socket fails, or the kernel returns a netlink error or unexpected reply.
#[cfg(target_os = "linux")]
pub async fn set_data_split(nic: &str, enable: bool) -> Result<()> {
    use crate::error::ResultExt;
    use futures_util::StreamExt as _;
    use netlink_packet_core::{NetlinkMessage, NetlinkPayload, NLM_F_ACK, NLM_F_REQUEST};
    use netlink_packet_generic::GenlMessage;

    let msg = build_data_split_set(nic, enable)?;
    let (connection, mut handle, _) =
        ethtool::new_connection().context("cannot open a generic netlink socket")?;
    let driver = tokio::spawn(connection);
    let result = async {
        let mut nl_msg = NetlinkMessage::from(GenlMessage::from_payload(msg));
        nl_msg.header.flags = NLM_F_REQUEST | NLM_F_ACK;

        let mut responses = std::pin::pin!(handle
            .handle
            .request(nl_msg)
            .await
            .map_err(CliError::netlink)
            .context("sending ETHTOOL_MSG_RINGS_SET failed")?);

        if let Some(response) = responses.next().await {
            let response =
                ResultExt::context(response, "decoding ETHTOOL_MSG_RINGS_SET reply failed")?;
            let (header, payload) = response.into_parts();
            match payload {
                NetlinkPayload::Error(err) => {
                    return Err(CliError::from(err.to_io()).context("netlink error"));
                }
                other => {
                    bail!(
                        "unexpected netlink payload in ETHTOOL_MSG_RINGS_SET reply: {:?}",
                        NetlinkMessage::new(header, other)
                    );
                }
            }
        }
        Ok(())
    }
    .await;
    driver.abort();
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn emit_genl<F: GenlFamily + Emitable>(msg: &F) -> Vec<u8> {
        let header = GenlHeader {
            cmd: msg.command(),
            version: msg.version(),
        };
        let mut buf = vec![0u8; header.buffer_len() + msg.buffer_len()];
        header.emit(&mut buf);
        msg.emit(&mut buf[header.buffer_len()..]);
        buf
    }

    fn changeable_nocache_copy() -> Vec<FeatureBit> {
        vec![FeatureBit {
            index: 41,
            name: "tx-nocache-copy".to_owned(),
            value: true,
        }]
    }

    #[cfg(target_endian = "little")]
    #[test]
    fn features_set_enable_matches_linux_strace_wire_bytes() {
        // Request turning `tx-nocache-copy` on for `dummy0`, captured with strace on Linux 6.18
        // (16-byte netlink header stripped).
        let expected: &[u8] = &[
            0x0c, 0x01, 0x00, 0x00, 0x10, 0x00, 0x01, 0x80, 0x0b, 0x00, 0x02, 0x00, 0x64, 0x75,
            0x6d, 0x6d, 0x79, 0x30, 0x00, 0x00, 0x34, 0x00, 0x03, 0x80, 0x08, 0x00, 0x02, 0x00,
            0x40, 0x00, 0x00, 0x00, 0x28, 0x00, 0x03, 0x80, 0x24, 0x00, 0x01, 0x80, 0x08, 0x00,
            0x01, 0x00, 0x29, 0x00, 0x00, 0x00, 0x14, 0x00, 0x02, 0x00, 0x74, 0x78, 0x2d, 0x6e,
            0x6f, 0x63, 0x61, 0x63, 0x68, 0x65, 0x2d, 0x63, 0x6f, 0x70, 0x79, 0x00, 0x04, 0x00,
            0x03, 0x00,
        ];

        let msg = build_feature_set(
            "dummy0",
            64,
            &changeable_nocache_copy(),
            "tx-nocache-copy",
            true,
        )
        .unwrap();
        let wire = emit_genl(&msg);
        assert_eq!(wire, expected);

        let header = GenlHeader::parse(&wire[..4]).unwrap();
        let parsed = FeatureSetMessage::parse_with_param(&wire[4..], header).unwrap();
        assert_eq!(parsed, msg);
    }

    #[cfg(target_endian = "little")]
    #[test]
    fn features_set_disable_omits_bit_value_flag() {
        // Same masked bitset with `ETHTOOL_A_BITSET_BIT_VALUE` omitted (clears the bit).
        let expected: &[u8] = &[
            0x0c, 0x01, 0x00, 0x00, 0x10, 0x00, 0x01, 0x80, 0x0b, 0x00, 0x02, 0x00, 0x64, 0x75,
            0x6d, 0x6d, 0x79, 0x30, 0x00, 0x00, 0x30, 0x00, 0x03, 0x80, 0x08, 0x00, 0x02, 0x00,
            0x40, 0x00, 0x00, 0x00, 0x24, 0x00, 0x03, 0x80, 0x20, 0x00, 0x01, 0x80, 0x08, 0x00,
            0x01, 0x00, 0x29, 0x00, 0x00, 0x00, 0x14, 0x00, 0x02, 0x00, 0x74, 0x78, 0x2d, 0x6e,
            0x6f, 0x63, 0x61, 0x63, 0x68, 0x65, 0x2d, 0x63, 0x6f, 0x70, 0x79, 0x00,
        ];

        let msg = build_feature_set(
            "dummy0",
            64,
            &changeable_nocache_copy(),
            "tx-nocache-copy",
            false,
        )
        .unwrap();
        let wire = emit_genl(&msg);
        assert_eq!(wire, expected);

        let header = GenlHeader::parse(&wire[..4]).unwrap();
        let parsed = FeatureSetMessage::parse_with_param(&wire[4..], header).unwrap();
        assert_eq!(parsed, msg);
    }

    #[cfg(target_endian = "little")]
    #[test]
    fn features_set_reply_parses_applied_linux_strace_wire_bytes() {
        // Kernel reply to `features_set_enable_matches_linux_strace_wire_bytes`, captured with
        // strace on Linux 6.18: empty `WANTED` bitset means every requested change took effect.
        let raw: &[u8] = &[
            0x0c, 0x01, 0x00, 0x00, 0x18, 0x00, 0x01, 0x80, 0x08, 0x00, 0x01, 0x00, 0x02, 0x00,
            0x00, 0x00, 0x0b, 0x00, 0x02, 0x00, 0x64, 0x75, 0x6d, 0x6d, 0x79, 0x30, 0x00, 0x00,
            0x10, 0x00, 0x03, 0x80, 0x08, 0x00, 0x02, 0x00, 0x40, 0x00, 0x00, 0x00, 0x04, 0x00,
            0x03, 0x80, 0x34, 0x00, 0x04, 0x80, 0x08, 0x00, 0x02, 0x00, 0x40, 0x00, 0x00, 0x00,
            0x28, 0x00, 0x03, 0x80, 0x24, 0x00, 0x01, 0x80, 0x08, 0x00, 0x01, 0x00, 0x29, 0x00,
            0x00, 0x00, 0x14, 0x00, 0x02, 0x00, 0x74, 0x78, 0x2d, 0x6e, 0x6f, 0x63, 0x61, 0x63,
            0x68, 0x65, 0x2d, 0x63, 0x6f, 0x70, 0x79, 0x00, 0x04, 0x00, 0x03, 0x00,
        ];

        let header = GenlHeader::parse(&raw[..4]).unwrap();
        let reply = FeatureSetMessage::parse_with_param(&raw[4..], header).unwrap();
        assert_eq!(reply.iface_name.as_deref(), Some("dummy0"));
        assert_eq!(reply.bitset_size, 64);
        assert!(reply.wanted.is_empty(), "{reply:?}");
    }

    #[cfg(target_endian = "little")]
    #[test]
    fn features_set_reply_reports_unapplied_bits_and_rejects_compact_or_wrong_cmd() {
        // Non-empty `WANTED` means the driver refused to apply that feature.
        let unapplied_raw: &[u8] = &[
            0x0c, 0x01, 0x00, 0x00, 0x34, 0x00, 0x03, 0x80, 0x08, 0x00, 0x02, 0x00, 0x40, 0x00,
            0x00, 0x00, 0x28, 0x00, 0x03, 0x80, 0x24, 0x00, 0x01, 0x80, 0x08, 0x00, 0x01, 0x00,
            0x29, 0x00, 0x00, 0x00, 0x14, 0x00, 0x02, 0x00, 0x74, 0x78, 0x2d, 0x6e, 0x6f, 0x63,
            0x61, 0x63, 0x68, 0x65, 0x2d, 0x63, 0x6f, 0x70, 0x79, 0x00, 0x04, 0x00, 0x03, 0x00,
        ];
        let header = GenlHeader::parse(&unapplied_raw[..4]).unwrap();
        let reply = FeatureSetMessage::parse_with_param(&unapplied_raw[4..], header).unwrap();
        assert_eq!(reply.wanted, changeable_nocache_copy());

        // Compact `WANTED` (`ETHTOOL_A_BITSET_VALUE` without `BITS`) is refused.
        let compact_raw: &[u8] = &[
            0x0c, 0x01, 0x00, 0x00, 0x14, 0x00, 0x03, 0x80, 0x08, 0x00, 0x02, 0x00, 0x40, 0x00,
            0x00, 0x00, 0x08, 0x00, 0x04, 0x00, 0x00, 0x00, 0x00, 0x00,
        ];
        let header = GenlHeader::parse(&compact_raw[..4]).unwrap();
        let err = FeatureSetMessage::parse_with_param(&compact_raw[4..], header).unwrap_err();
        assert!(err.to_string().contains("compact"), "{err}");

        // Wrong generic netlink command is refused.
        let wrong_header = GenlHeader {
            cmd: 11,
            version: 1,
        };
        let err = FeatureSetMessage::parse_with_param(&[], wrong_header).unwrap_err();
        assert!(
            err.to_string()
                .contains("unexpected ethtool reply command 11"),
            "{err}"
        );
    }

    #[test]
    fn features_set_refuses_unknown_fixed_or_invalid_inputs() {
        let hw = changeable_nocache_copy();
        for bad_feature in ["tls-hw-tx-offload", ""] {
            let err = build_feature_set("dummy0", 64, &hw, bad_feature, true).unwrap_err();
            assert!(err.to_string().contains("is not a feature"), "{err}");
        }

        let fixed = vec![FeatureBit {
            index: 41,
            name: "tx-nocache-copy".to_owned(),
            value: false,
        }];
        let err = build_feature_set("dummy0", 64, &fixed, "tx-nocache-copy", true).unwrap_err();
        assert!(err.to_string().contains("is not a feature"), "{err}");

        let too_long = "a".repeat(ALTIFNAMSIZ);
        for bad_iface in ["", "eth\x00x", too_long.as_str()] {
            let err = build_feature_set(bad_iface, 64, &hw, "tx-nocache-copy", true).unwrap_err();
            assert!(
                err.to_string().contains("not a valid interface name"),
                "{err}"
            );
        }
    }

    #[cfg(target_endian = "little")]
    #[test]
    fn rings_set_data_split_matches_linux_strace_wire_bytes() {
        // Matches `ethtool -G eth0 tcp-data-split on` on Linux 6.18:
        // GenlHeader (cmd=16, version=1) + ETHTOOL_A_RINGS_HEADER(DEV_NAME="eth0")
        // + ETHTOOL_A_RINGS_TCP_DATA_SPLIT(2 = ENABLED).
        let expected_on: &[u8] = &[
            0x10, 0x01, 0x00, 0x00, 0x10, 0x00, 0x01, 0x80, 0x09, 0x00, 0x02, 0x00, 0x65, 0x74,
            0x68, 0x30, 0x00, 0x00, 0x00, 0x00, 0x05, 0x00, 0x0b, 0x00, 0x02, 0x00, 0x00, 0x00,
        ];
        let on = build_data_split_set("eth0", true).unwrap();
        assert_eq!(emit_genl(&on), expected_on);

        // Disabled = 1 (`ETHTOOL_TCP_DATA_SPLIT_DISABLED`).
        let expected_off: &[u8] = &[
            0x10, 0x01, 0x00, 0x00, 0x10, 0x00, 0x01, 0x80, 0x09, 0x00, 0x02, 0x00, 0x65, 0x74,
            0x68, 0x30, 0x00, 0x00, 0x00, 0x00, 0x05, 0x00, 0x0b, 0x00, 0x01, 0x00, 0x00, 0x00,
        ];
        let off = build_data_split_set("eth0", false).unwrap();
        assert_eq!(emit_genl(&off), expected_off);
    }

    #[test]
    fn rings_set_refuses_invalid_iface_and_unexpected_reply() {
        let too_long = "a".repeat(ALTIFNAMSIZ);
        for bad_iface in ["", "eth\x00x", too_long.as_str()] {
            let err = build_data_split_set(bad_iface, true).unwrap_err();
            assert!(
                err.to_string().contains("not a valid interface name"),
                "{err}"
            );
        }

        let err = RingSetMessage::parse_with_param(
            &[],
            GenlHeader {
                cmd: 16,
                version: 1,
            },
        )
        .unwrap_err();
        assert!(
            err.to_string()
                .contains("unexpected ethtool reply command 16"),
            "{err}"
        );
    }
}
