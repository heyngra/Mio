#[cfg(any(target_os = "linux", test))]
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

#[cfg(any(target_os = "linux", test))]
use super::key_parts;

#[cfg(target_os = "linux")]
const MARKER_DIR: &str = "/run/mio-bt-spoofed";

#[cfg(any(target_os = "linux", test))]
const MGMT_EV_CMD_COMPLETE: u16 = 0x0001;
#[cfg(any(target_os = "linux", test))]
const MGMT_EV_CMD_STATUS: u16 = 0x0002;

#[cfg(target_os = "linux")]
const MGMT_INDEX_NONE: u16 = 0xFFFF;
#[cfg(target_os = "linux")]
const MGMT_OP_READ_INDEX_LIST: u16 = 0x0003;
#[cfg(target_os = "linux")]
const MGMT_OP_READ_INFO: u16 = 0x0004;
#[cfg(target_os = "linux")]
const MGMT_OP_SET_POWERED: u16 = 0x0005;
#[cfg(target_os = "linux")]
const MGMT_OP_SET_PUBLIC_ADDRESS: u16 = 0x0039;

#[cfg(any(target_os = "linux", test))]
const MGMT_SETTING_POWERED: u32 = 0x0000_0001;

pub fn parse_mac(s: &str) -> Option<[u8; 6]> {
    let mut out = [0u8; 6];
    let mut parts = s.split(':');
    for slot in &mut out {
        let hex = parts.next()?;
        if hex.len() != 2 {
            return None;
        }
        *slot = u8::from_str_radix(hex, 16).ok()?;
    }
    if parts.next().is_some() {
        return None;
    }
    Some(out)
}

pub fn format_mac(mac: [u8; 6]) -> String {
    format!(
        "{:02X}:{:02X}:{:02X}:{:02X}:{:02X}:{:02X}",
        mac[0], mac[1], mac[2], mac[3], mac[4], mac[5]
    )
}

/// Derive a deterministic locally-administered unicast Bluetooth address from
/// the adapter's hardware MAC so Mio appears as a separate host from the
/// machine's installed OS.
pub fn spoof_mac(real: [u8; 6]) -> [u8; 6] {
    let mut hasher = Sha256::new();
    hasher.update(b"mio-bt-mac-v1:");
    hasher.update(real);
    let digest = hasher.finalize();
    let mut out = [
        digest[0], digest[1], digest[2], digest[3], digest[4], digest[5],
    ];
    // Set locally-administered bit (0x02) and clear multicast bit (0x01).
    // This also guarantees out is neither 00:00:00:00:00:00 nor FF:FF:FF:FF:FF:FF.
    out[0] = (out[0] | 0x02) & !0x01;
    if out == real {
        out[5] ^= 0x01;
    }
    out
}

#[cfg(any(target_os = "linux", test))]
fn to_mgmt_bdaddr(mac: [u8; 6]) -> [u8; 6] {
    [mac[5], mac[4], mac[3], mac[2], mac[1], mac[0]]
}

#[cfg(any(target_os = "linux", test))]
fn from_mgmt_bdaddr(raw: [u8; 6]) -> [u8; 6] {
    [raw[5], raw[4], raw[3], raw[2], raw[1], raw[0]]
}

#[cfg(any(target_os = "linux", test))]
fn encode_cmd(opcode: u16, index: u16, payload: &[u8]) -> Vec<u8> {
    let mut buf = Vec::with_capacity(6 + payload.len());
    buf.extend_from_slice(&opcode.to_le_bytes());
    buf.extend_from_slice(&index.to_le_bytes());
    buf.extend_from_slice(&(payload.len() as u16).to_le_bytes());
    buf.extend_from_slice(payload);
    buf
}

#[cfg(any(target_os = "linux", test))]
fn decode_reply(
    buf: &[u8],
    expected_opcode: u16,
    expected_index: u16,
) -> Option<Result<&[u8], u8>> {
    if buf.len() < 9 {
        return None;
    }
    let event = u16::from_le_bytes([buf[0], buf[1]]);
    let index = u16::from_le_bytes([buf[2], buf[3]]);
    let len = usize::from(u16::from_le_bytes([buf[4], buf[5]]));
    if index != expected_index || len < 3 || buf.len() < 6 + len {
        return None;
    }
    let param = &buf[6..6 + len];
    let cmd_opcode = u16::from_le_bytes([param[0], param[1]]);
    let status = param[2];
    if cmd_opcode != expected_opcode {
        return None;
    }
    match event {
        MGMT_EV_CMD_COMPLETE => {
            if status == 0 {
                Some(Ok(&param[3..]))
            } else {
                Some(Err(status))
            }
        }
        MGMT_EV_CMD_STATUS => {
            if status == 0 {
                Some(Ok(&[]))
            } else {
                Some(Err(status))
            }
        }
        _ => None,
    }
}

#[cfg(any(target_os = "linux", test))]
fn parse_index_list(payload: &[u8]) -> Vec<u16> {
    if payload.len() < 2 {
        return Vec::new();
    }
    let count = usize::from(u16::from_le_bytes([payload[0], payload[1]]));
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let start = 2 + i * 2;
        if start + 2 > payload.len() {
            break;
        }
        out.push(u16::from_le_bytes([payload[start], payload[start + 1]]));
    }
    out
}

#[cfg(any(target_os = "linux", test))]
fn parse_controller_info(payload: &[u8]) -> Option<([u8; 6], bool)> {
    // mgmt_rp_read_info: bdaddr[6], version[1], manufacturer[2],
    // supported_settings[4], current_settings[4], ...
    if payload.len() < 17 {
        return None;
    }
    let raw = [
        payload[0], payload[1], payload[2], payload[3], payload[4], payload[5],
    ];
    let current_settings = u32::from_le_bytes([payload[13], payload[14], payload[15], payload[16]]);
    let powered = (current_settings & MGMT_SETTING_POWERED) != 0;
    Some((from_mgmt_bdaddr(raw), powered))
}

#[cfg(any(target_os = "linux", test))]
fn marker_path(dir: &Path, address: &str) -> PathBuf {
    dir.join(address.replace(':', "-"))
}

#[cfg(any(target_os = "linux", test))]
fn should_spoof(current: &str, saved: &[(String, String)], marker_dir: &Path) -> bool {
    if marker_path(marker_dir, current).exists() {
        return false;
    }
    let has_saved_for_current = saved.iter().any(|(name, _)| {
        key_parts(name).is_some_and(|(adapter, _)| adapter.eq_ignore_ascii_case(current))
    });
    !has_saved_for_current
}

#[cfg(any(target_os = "linux", test))]
fn record_spoofed(marker_dir: &Path, spoofed: &str) {
    if std::fs::create_dir_all(marker_dir).is_ok() {
        let _ = std::fs::write(marker_path(marker_dir, spoofed), b"");
    }
}

#[cfg(target_os = "linux")]
fn status_name(code: u8) -> &'static str {
    match code {
        0x00 => "success",
        0x01 => "unknown command",
        0x02 => "not connected",
        0x03 => "failed",
        0x04 => "connect failed",
        0x05 => "auth failed",
        0x06 => "not paired",
        0x07 => "no resources",
        0x08 => "timeout",
        0x09 => "already connected",
        0x0a => "busy",
        0x0b => "rejected",
        0x0c => "not supported",
        0x0d => "invalid params",
        0x0e => "disconnected",
        0x0f => "not powered",
        0x10 => "cancelled",
        0x11 => "invalid index",
        0x12 => "rfkilled",
        0x13 => "already paired",
        0x14 => "permission denied",
        _ => "unknown status",
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    use std::path::Path;
    use std::time::{Duration, Instant};

    use super::{
        MARKER_DIR, MGMT_INDEX_NONE, MGMT_OP_READ_INDEX_LIST, MGMT_OP_READ_INFO,
        MGMT_OP_SET_POWERED, MGMT_OP_SET_PUBLIC_ADDRESS, decode_reply, encode_cmd, format_mac,
        parse_controller_info, parse_index_list, record_spoofed, should_spoof, spoof_mac,
        status_name, to_mgmt_bdaddr,
    };

    const AF_BLUETOOTH: libc::c_int = 31;
    const BTPROTO_HCI: libc::c_int = 1;
    const HCI_DEV_NONE: u16 = 0xFFFF;
    const HCI_CHANNEL_CONTROL: u16 = 3;
    const CALL_TIMEOUT: Duration = Duration::from_secs(2);

    #[repr(C)]
    struct SockaddrHci {
        hci_family: libc::sa_family_t,
        hci_dev: u16,
        hci_channel: u16,
    }

    enum MgmtError {
        Io(std::io::Error),
        Status(u8),
        Timeout,
    }

    impl std::fmt::Display for MgmtError {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            match self {
                Self::Io(e) => write!(f, "{e}"),
                Self::Status(code) => write!(f, "{} (0x{code:02x})", status_name(*code)),
                Self::Timeout => write!(f, "timed out"),
            }
        }
    }

    struct MgmtSocket {
        fd: OwnedFd,
    }

    impl MgmtSocket {
        fn open() -> std::io::Result<Self> {
            let raw = unsafe {
                libc::socket(
                    AF_BLUETOOTH,
                    libc::SOCK_RAW | libc::SOCK_CLOEXEC,
                    BTPROTO_HCI,
                )
            };
            if raw < 0 {
                return Err(std::io::Error::last_os_error());
            }
            let fd = unsafe { OwnedFd::from_raw_fd(raw) };

            let tv = libc::timeval {
                tv_sec: CALL_TIMEOUT.as_secs() as libc::time_t,
                tv_usec: 0,
            };
            for opt in [libc::SO_RCVTIMEO, libc::SO_SNDTIMEO] {
                let rc = unsafe {
                    libc::setsockopt(
                        fd.as_raw_fd(),
                        libc::SOL_SOCKET,
                        opt,
                        (&raw const tv).cast::<libc::c_void>(),
                        std::mem::size_of::<libc::timeval>() as libc::socklen_t,
                    )
                };
                if rc < 0 {
                    return Err(std::io::Error::last_os_error());
                }
            }

            let addr = SockaddrHci {
                hci_family: AF_BLUETOOTH as libc::sa_family_t,
                hci_dev: HCI_DEV_NONE,
                hci_channel: HCI_CHANNEL_CONTROL,
            };
            let rc = unsafe {
                libc::bind(
                    fd.as_raw_fd(),
                    (&raw const addr).cast::<libc::sockaddr>(),
                    std::mem::size_of::<SockaddrHci>() as libc::socklen_t,
                )
            };
            if rc < 0 {
                return Err(std::io::Error::last_os_error());
            }

            Ok(Self { fd })
        }

        fn call(&self, opcode: u16, index: u16, payload: &[u8]) -> Result<Vec<u8>, MgmtError> {
            let cmd = encode_cmd(opcode, index, payload);
            let sent = unsafe {
                libc::write(
                    self.fd.as_raw_fd(),
                    cmd.as_ptr().cast::<libc::c_void>(),
                    cmd.len(),
                )
            };
            if sent < 0 {
                return Err(MgmtError::Io(std::io::Error::last_os_error()));
            }
            if sent as usize != cmd.len() {
                return Err(MgmtError::Io(std::io::Error::new(
                    std::io::ErrorKind::WriteZero,
                    "short write to Bluetooth MGMT socket",
                )));
            }

            let deadline = Instant::now() + CALL_TIMEOUT;
            let mut buf = [0u8; 1024];
            while Instant::now() < deadline {
                let n = unsafe {
                    libc::read(
                        self.fd.as_raw_fd(),
                        buf.as_mut_ptr().cast::<libc::c_void>(),
                        buf.len(),
                    )
                };
                if n < 0 {
                    let err = std::io::Error::last_os_error();
                    if err.kind() == std::io::ErrorKind::Interrupted {
                        continue;
                    }
                    if matches!(
                        err.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                    ) {
                        return Err(MgmtError::Timeout);
                    }
                    return Err(MgmtError::Io(err));
                }
                let slice = &buf[..n as usize];
                if let Some(reply) = decode_reply(slice, opcode, index) {
                    return reply.map(|data| data.to_vec()).map_err(MgmtError::Status);
                }
            }
            Err(MgmtError::Timeout)
        }
    }

    pub(super) fn spoof_adapters(saved: &[(String, String)]) -> bool {
        let sock = match MgmtSocket::open() {
            Ok(s) => s,
            Err(e) => {
                eprintln!("mio: bluetooth: cannot open MGMT socket for MAC spoofing: {e}");
                return false;
            }
        };
        let indices = match sock.call(MGMT_OP_READ_INDEX_LIST, MGMT_INDEX_NONE, &[]) {
            Ok(data) => parse_index_list(&data),
            Err(e) => {
                eprintln!("mio: bluetooth: cannot list adapters for MAC spoofing: {e}");
                return false;
            }
        };

        let marker_dir = Path::new(MARKER_DIR);
        let mut changed = false;
        for index in indices {
            let info = match sock.call(MGMT_OP_READ_INFO, index, &[]) {
                Ok(data) => data,
                Err(e) => {
                    eprintln!("mio: bluetooth: cannot read hci{index} info: {e}");
                    continue;
                }
            };
            let Some((current_bytes, was_powered)) = parse_controller_info(&info) else {
                continue;
            };
            let current = format_mac(current_bytes);
            if !should_spoof(&current, saved, marker_dir) {
                continue;
            }

            let target_bytes = spoof_mac(current_bytes);
            let target = format_mac(target_bytes);

            if was_powered && let Err(e) = sock.call(MGMT_OP_SET_POWERED, index, &[0]) {
                eprintln!(
                    "mio: bluetooth: cannot power off hci{index} ({current}) for MAC spoofing: {e}"
                );
                continue;
            }

            let bdaddr = to_mgmt_bdaddr(target_bytes);
            match sock.call(MGMT_OP_SET_PUBLIC_ADDRESS, index, &bdaddr) {
                Ok(_) => {
                    record_spoofed(marker_dir, &target);
                    eprintln!("mio: bluetooth: spoofed hci{index} address {current} -> {target}");
                    changed = true;
                }
                Err(e) => {
                    eprintln!(
                        "mio: bluetooth: hci{index} ({current}) does not support MAC spoofing ({e}); keeping hardware address"
                    );
                    if was_powered {
                        let _ = sock.call(MGMT_OP_SET_POWERED, index, &[1]);
                    }
                }
            }
        }
        changed
    }
}

pub(super) fn spoof_adapters(saved: &[(String, String)]) -> bool {
    #[cfg(target_os = "linux")]
    return linux::spoof_adapters(saved);
    #[cfg(not(target_os = "linux"))]
    {
        let _ = saved;
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mac_parse_and_format_round_trip() {
        let parsed = parse_mac("aa:bb:cc:dd:ee:0f").unwrap();
        assert_eq!(parsed, [0xAA, 0xBB, 0xCC, 0xDD, 0xEE, 0x0F]);
        assert_eq!(format_mac(parsed), "AA:BB:CC:DD:EE:0F");
        assert_eq!(parse_mac("AA:BB:CC:DD:EE"), None);
        assert_eq!(parse_mac("AA:BB:CC:DD:EE:FF:00"), None);
        assert_eq!(parse_mac("AA:BB:CC:DD:EE:GG"), None);
        assert_eq!(parse_mac("A:BB:CC:DD:EE:FF"), None);
    }

    #[test]
    fn spoofed_mac_is_deterministic_valid_laa_unicast_and_distinct() {
        let samples = [
            [0x00, 0x00, 0x00, 0x00, 0x00, 0x00],
            [0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF],
            [0xAA, 0xBB, 0xCC, 0xDD, 0xEE, 0xFF],
            [0x02, 0x11, 0x22, 0x33, 0x44, 0x55],
        ];
        for real in samples {
            let s1 = spoof_mac(real);
            let s2 = spoof_mac(real);
            assert_eq!(s1, s2);
            assert_ne!(s1, real);
            assert_ne!(s1, [0x00; 6]);
            assert_ne!(s1, [0xFF; 6]);
            // Locally administered (bit 1 = 1) and unicast (bit 0 = 0).
            assert_eq!(s1[0] & 0x03, 0x02);
        }
        assert_ne!(
            spoof_mac([0xAA, 0xBB, 0xCC, 0xDD, 0xEE, 0x01]),
            spoof_mac([0xAA, 0xBB, 0xCC, 0xDD, 0xEE, 0x02])
        );
    }

    #[test]
    fn mgmt_bdaddr_reverses_byte_order() {
        let msb = [0xAA, 0xBB, 0xCC, 0xDD, 0xEE, 0xFF];
        let wire = to_mgmt_bdaddr(msb);
        assert_eq!(wire, [0xFF, 0xEE, 0xDD, 0xCC, 0xBB, 0xAA]);
        assert_eq!(from_mgmt_bdaddr(wire), msb);
    }

    #[test]
    fn encode_and_decode_mgmt_frames() {
        let cmd = encode_cmd(0x0039, 0x0001, &[1, 2, 3, 4, 5, 6]);
        assert_eq!(cmd, [0x39, 0x00, 0x01, 0x00, 0x06, 0x00, 1, 2, 3, 4, 5, 6]);

        // Command complete success with 2-byte return param
        let ok = [
            0x01, 0x00, 0x01, 0x00, 0x05, 0x00, 0x39, 0x00, 0x00, 0xAA, 0xBB,
        ];
        assert_eq!(
            decode_reply(&ok, 0x0039, 0x0001),
            Some(Ok(&[0xAA, 0xBB][..]))
        );

        // Wrong index or wrong opcode is ignored
        assert_eq!(decode_reply(&ok, 0x0039, 0x0000), None);
        assert_eq!(decode_reply(&ok, 0x0004, 0x0001), None);

        // Command status NOT_SUPPORTED (0x0c)
        let err = [0x02, 0x00, 0x00, 0x00, 0x03, 0x00, 0x39, 0x00, 0x0c];
        assert_eq!(decode_reply(&err, 0x0039, 0x0000), Some(Err(0x0c)));

        // Unrelated event (MGMT_EV_NEW_SETTINGS = 0x0006) is ignored
        let other = [0x06, 0x00, 0x00, 0x00, 0x04, 0x00, 0x01, 0x00, 0x00, 0x00];
        assert_eq!(decode_reply(&other, 0x0039, 0x0000), None);
    }

    #[test]
    fn parse_index_list_and_controller_info_payloads() {
        let idx = parse_index_list(&[0x02, 0x00, 0x00, 0x00, 0x01, 0x00]);
        assert_eq!(idx, vec![0, 1]);
        assert!(parse_index_list(&[0x00, 0x00]).is_empty());

        let mut info = [0u8; 20];
        // Little-endian bdaddr for AA:BB:CC:DD:EE:FF
        info[0..6].copy_from_slice(&[0xFF, 0xEE, 0xDD, 0xCC, 0xBB, 0xAA]);
        // current_settings at bytes 13..17 with MGMT_SETTING_POWERED = 1
        info[13..17].copy_from_slice(&1u32.to_le_bytes());
        assert_eq!(
            parse_controller_info(&info),
            Some(([0xAA, 0xBB, 0xCC, 0xDD, 0xEE, 0xFF], true))
        );
        info[13..17].copy_from_slice(&0u32.to_le_bytes());
        assert_eq!(
            parse_controller_info(&info),
            Some(([0xAA, 0xBB, 0xCC, 0xDD, 0xEE, 0xFF], false))
        );
    }

    #[test]
    fn should_spoof_preserves_existing_profiles_and_prevents_double_spoofing() {
        let dir = tempfile::tempdir().unwrap();
        let real = "AA:BB:CC:DD:EE:FF";
        let spoofed = format_mac(spoof_mac(parse_mac(real).unwrap()));

        // Fresh profile -> spoof
        assert!(should_spoof(real, &[], dir.path()));

        // Reboot with saved keys under spoofed MAC -> still spoof the real MAC
        let saved_spoofed = vec![(format!("bt.{spoofed}/11:22:33:44:55:66"), "info".into())];
        assert!(should_spoof(real, &saved_spoofed, dir.path()));

        // Existing profile with saved keys under real MAC -> preserve, do not spoof
        let saved_real = vec![(format!("bt.{real}/11:22:33:44:55:66"), "info".into())];
        assert!(!should_spoof(real, &saved_real, dir.path()));

        // Already spoofed in this boot (marker exists) -> do not double-spoof
        record_spoofed(dir.path(), &spoofed);
        assert!(!should_spoof(&spoofed, &[], dir.path()));
    }
}
