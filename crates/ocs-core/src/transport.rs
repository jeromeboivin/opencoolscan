//! Command transport.
//!
//! The Coolscan LS-40/LS-50/LS-5000 speak a SCSI-like command set tunnelled over
//! two USB bulk endpoints with Nikon's own framing (as in the SANE coolscan3 backend):
//!
//! 1. host → CDB (6 or 10 bytes)
//! 2. host → `0xD0` ("phase query"), device → 1 byte phase:
//!    `0x00` no command, `0x01` status, `0x02` data out, `0x03` data in
//! 3. data phase (host → data, or device → data)
//! 4. device → 8 status bytes (byte 1 low nibble: sense key, 2: ASC, 3: ASCQ)

use std::time::Duration;

use log::{debug, trace, warn};

use crate::error::{Error, Result};
use crate::protocol::{cdb_len, Sense};

pub const PHASE_QUERY: u8 = 0xd0;
pub const PHASE_NONE: u8 = 0x00;
pub const PHASE_STATUS: u8 = 0x01;
pub const PHASE_OUT: u8 = 0x02;
pub const PHASE_IN: u8 = 0x03;
/// Byte Nikon's own driver writes before reading the status block.
pub const STATUS_REQUEST: u8 = 0x06;

/// How the 8 status bytes are obtained after a command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatusMode {
    /// Read them directly (SANE coolscan2/coolscan3 behaviour; verified on a real
    /// LS-40 with firmware 1.20).
    Direct,
    /// Write `0x06` first, then read (Nikon driver behaviour).
    Request,
}

/// Raw byte pipe to the device (a pair of bulk endpoints).
pub trait BulkPipe: Send {
    fn write(&mut self, data: &[u8]) -> Result<()>;
    /// Read exactly `len` bytes (the device may deliver them in several packets).
    fn read(&mut self, len: usize) -> Result<Vec<u8>>;
    /// Read with a specific timeout (used to probe the status protocol).
    fn read_timeout(&mut self, len: usize, _timeout: Duration) -> Result<Vec<u8>> {
        self.read(len)
    }
    fn write_timeout(&mut self, data: &[u8], _timeout: Duration) -> Result<()> {
        self.write(data)
    }
    /// Discard anything pending on the IN pipe; returns the number of bytes dropped.
    fn drain(&mut self) -> usize {
        0
    }
    fn describe(&self) -> String;
}

/// Result of one command.
#[derive(Debug, Clone)]
pub struct Reply {
    pub data: Vec<u8>,
    pub sense: Sense,
}

/// Something that executes scanner commands.
pub trait Transport: Send {
    /// `packet` = CDB followed by optional data-out bytes. `data_in` = bytes expected back.
    fn command(&mut self, packet: &[u8], data_in: usize) -> Result<Reply>;
    fn describe(&self) -> String;
    /// Try to bring a desynchronised device back to the "waiting for a CDB" state.
    fn recover(&mut self) -> Result<()> {
        Ok(())
    }
}

/// Nikon USB framing on top of any [`BulkPipe`].
pub struct NikonUsb<P: BulkPipe> {
    pipe: P,
    status_mode: StatusMode,
}

impl<P: BulkPipe> NikonUsb<P> {
    pub fn new(pipe: P) -> Self {
        let status_mode = match std::env::var("OCS_STATUS_MODE").as_deref() {
            Ok("request") | Ok("nikon") => StatusMode::Request,
            _ => StatusMode::Direct,
        };
        NikonUsb { pipe, status_mode }
    }
    pub fn with_status_mode(mut self, m: StatusMode) -> Self {
        self.status_mode = m;
        self
    }
    pub fn status_mode(&self) -> StatusMode {
        self.status_mode
    }
    fn read_status(&mut self) -> Result<Vec<u8>> {
        match self.status_mode {
            StatusMode::Request => {
                self.pipe.write(&[STATUS_REQUEST])?;
                self.pipe.read(8)
            }
            StatusMode::Direct => self.pipe.read(8),
        }
    }
    pub fn into_inner(self) -> P {
        self.pipe
    }
}

impl<P: BulkPipe> Transport for NikonUsb<P> {
    fn command(&mut self, packet: &[u8], data_in: usize) -> Result<Reply> {
        let op = *packet
            .first()
            .ok_or_else(|| Error::Protocol("empty command".into()))?;
        let n_cmd =
            cdb_len(op).ok_or_else(|| Error::Protocol(format!("unknown opcode {op:#04x}")))?;
        if packet.len() < n_cmd {
            return Err(Error::Protocol(format!("short CDB for {op:#04x}")));
        }
        let data_out = &packet[n_cmd..];
        if !data_out.is_empty() && data_in > 0 {
            return Err(Error::Protocol(
                "both data in and data out requested".into(),
            ));
        }
        trace!(
            "cmd {:02x?} out={} in={}",
            &packet[..n_cmd],
            data_out.len(),
            data_in
        );

        self.pipe.write(&packet[..n_cmd])?;
        self.pipe.write(&[PHASE_QUERY])?;
        let phase = self.pipe.read(1)?[0];
        trace!("phase = {phase:#04x}");

        let mut data = Vec::new();
        match phase {
            PHASE_OUT if !data_out.is_empty() => self.pipe.write(data_out)?,
            PHASE_IN if data_in > 0 => data = self.pipe.read(data_in)?,
            PHASE_NONE => {
                return Err(Error::Protocol(format!(
                    "scanner did not accept command {op:#04x}"
                )))
            }
            PHASE_OUT | PHASE_IN => {
                return Err(Error::Protocol(format!(
                    "unexpected data phase {phase} for command {op:#04x}"
                )))
            }
            _ => {
                if !data_out.is_empty() || data_in > 0 {
                    warn!("non-data phase {phase} although data expected for {op:#04x}");
                }
            }
        }
        let st = self.read_status()?;
        let st: [u8; 8] = st
            .try_into()
            .map_err(|_| Error::Protocol("short status".into()))?;
        let sense = Sense::from_status_bytes(&st);
        if sense.key != 0 {
            debug!("cmd {op:#04x}: sense {sense}");
        }
        Ok(Reply { data, sense })
    }

    fn describe(&self) -> String {
        self.pipe.describe()
    }

    /// Resynchronise with a scanner whose command parser is out of step (e.g. a
    /// previous program died mid-command, or sent too many data bytes): drain the IN
    /// pipe, then issue phase queries, padding with zero bytes until the device
    /// answers, and consume the resulting status.
    fn recover(&mut self) -> Result<()> {
        let t = Duration::from_millis(600);
        for attempt in 0..16 {
            let dropped = self.pipe.drain();
            if dropped > 0 {
                debug!("recover: drained {dropped} bytes");
            }
            if self.pipe.write_timeout(&[PHASE_QUERY], t).is_err() {
                debug!("recover #{attempt}: OUT not accepted");
                continue;
            }
            match self.pipe.read_timeout(1, t) {
                Ok(p) => {
                    debug!("recover #{attempt}: phase {:#04x}", p[0]);
                    match p[0] {
                        PHASE_STATUS | PHASE_NONE => {
                            let _ = self.pipe.read_timeout(8, t);
                            self.pipe.drain();
                            return Ok(());
                        }
                        PHASE_IN => {
                            self.pipe.drain();
                        }
                        PHASE_OUT => {
                            // device wants data: give it zeros until it is satisfied
                            let _ = self.pipe.write_timeout(&[0u8; 64], t);
                        }
                        _ => {}
                    }
                }
                Err(_) => {
                    // probably in the middle of a CDB: pad it
                    let _ = self.pipe.write_timeout(&[0u8], t);
                }
            }
        }
        Err(Error::Protocol(
            "could not resynchronise with the scanner — please switch it off and on".into(),
        ))
    }
}

/// Real USB connection using the pure-Rust `nusb` crate (no libusb needed).
pub mod usb {
    use super::*;
    use nusb::descriptors::TransferType;
    use nusb::transfer::{Buffer, Bulk, Direction, In, Out};
    use nusb::MaybeFuture;

    pub const NIKON_VID: u16 = 0x04b0;
    /// LS-40 (Coolscan IV ED), LS-50 (Coolscan V ED), LS-5000.
    pub const SUPPORTED_PIDS: [(u16, &str); 3] = [
        (0x4000, "LS-40 ED"),
        (0x4001, "LS-50 ED"),
        (0x4002, "LS-5000 ED"),
    ];

    #[derive(Debug, Clone)]
    pub struct Found {
        pub info: nusb::DeviceInfo,
        pub name: &'static str,
    }

    pub fn list() -> Result<Vec<Found>> {
        let devs = nusb::list_devices()
            .wait()
            .map_err(|e| Error::Usb(e.to_string()))?;
        Ok(devs
            .filter(|d| d.vendor_id() == NIKON_VID)
            .filter_map(|d| {
                SUPPORTED_PIDS
                    .iter()
                    .find(|(p, _)| *p == d.product_id())
                    .map(|(_, n)| Found {
                        info: d.clone(),
                        name: n,
                    })
            })
            .collect())
    }

    pub struct UsbPipe {
        ep_out: nusb::Endpoint<Bulk, Out>,
        ep_in: nusb::Endpoint<Bulk, In>,
        _iface: nusb::Interface,
        desc: String,
        timeout: Duration,
        /// Bytes received beyond what the caller asked for (should not happen, kept for safety).
        leftover: Vec<u8>,
    }

    impl UsbPipe {
        pub fn open(found: &Found) -> Result<Self> {
            let dev = found
                .info
                .open()
                .wait()
                .map_err(|e| Error::Usb(format!("open: {e} (check udev permissions)")))?;
            let cfg = dev
                .active_configuration()
                .map_err(|e| Error::Usb(e.to_string()))?;
            let mut chosen = None;
            for iface in cfg.interfaces() {
                for alt in iface.alt_settings() {
                    let mut ein = None;
                    let mut eout = None;
                    for ep in alt.endpoints() {
                        if ep.transfer_type() == TransferType::Bulk {
                            match ep.direction() {
                                Direction::In => ein = ein.or(Some(ep.address())),
                                Direction::Out => eout = eout.or(Some(ep.address())),
                            }
                        }
                    }
                    if let (Some(i), Some(o)) = (ein, eout) {
                        chosen = Some((iface.interface_number(), i, o));
                        break;
                    }
                }
                if chosen.is_some() {
                    break;
                }
            }
            let (ifn, ein, eout) =
                chosen.ok_or_else(|| Error::Usb("no bulk endpoints found".into()))?;
            let iface = dev
                .detach_and_claim_interface(ifn)
                .wait()
                .map_err(|e| Error::Usb(format!("claim interface {ifn}: {e}")))?;
            let mut ep_out = iface
                .endpoint::<Bulk, Out>(eout)
                .map_err(|e| Error::Usb(e.to_string()))?;
            let mut ep_in = iface
                .endpoint::<Bulk, In>(ein)
                .map_err(|e| Error::Usb(e.to_string()))?;
            // Resynchronise data toggles (a previous session may have left them out of step;
            // SANE's sanei_usb does the same).
            if std::env::var_os("OCS_NO_CLEAR_HALT").is_none() {
                if let Err(e) = ep_out.clear_halt().wait() {
                    warn!("clear halt (out): {e}");
                }
                if let Err(e) = ep_in.clear_halt().wait() {
                    warn!("clear halt (in): {e}");
                }
            }
            let desc = format!(
                "usb:{:03}:{:03} {} (if {ifn}, in {ein:#04x}, out {eout:#04x})",
                found.info.busnum(),
                found.info.device_address(),
                found.name
            );
            debug!("opened {desc}");
            let mut pipe = UsbPipe {
                ep_out,
                ep_in,
                _iface: iface,
                desc,
                timeout: Duration::from_secs(30),
                leftover: Vec::new(),
            };
            let n = pipe.drain();
            if n > 0 {
                warn!("drained {n} stale bytes left by a previous session");
            }
            Ok(pipe)
        }
    }

    impl BulkPipe for UsbPipe {
        fn write(&mut self, data: &[u8]) -> Result<()> {
            let c = self
                .ep_out
                .transfer_blocking(Buffer::from(data.to_vec()), self.timeout);
            match c.status {
                Ok(()) => Ok(()),
                Err(nusb::transfer::TransferError::Cancelled) => Err(Error::Timeout),
                Err(e) => Err(Error::Usb(format!("bulk out: {e}"))),
            }
        }

        fn write_timeout(&mut self, data: &[u8], timeout: Duration) -> Result<()> {
            let saved = self.timeout;
            self.timeout = timeout;
            let r = self.write(data);
            self.timeout = saved;
            r
        }

        fn drain(&mut self) -> usize {
            let mut n = self.leftover.len();
            self.leftover.clear();
            let mps = self.ep_in.max_packet_size().max(1);
            for _ in 0..64 {
                let c = self
                    .ep_in
                    .transfer_blocking(Buffer::new(mps), Duration::from_millis(250));
                match c.status {
                    Ok(()) if c.actual_len > 0 => {
                        debug!("drain: {:02x?}", &c.buffer[..c.actual_len.min(16)]);
                        n += c.actual_len;
                    }
                    _ => break,
                }
            }
            n
        }

        fn read_timeout(&mut self, len: usize, timeout: Duration) -> Result<Vec<u8>> {
            let saved = self.timeout;
            self.timeout = timeout;
            let r = self.read(len);
            self.timeout = saved;
            r
        }

        fn read(&mut self, len: usize) -> Result<Vec<u8>> {
            let mut out = std::mem::take(&mut self.leftover);
            let mps = self.ep_in.max_packet_size().max(1);
            // Large transfers in chunks; each chunk a multiple of the packet size.
            const CHUNK: usize = 64 * 1024;
            while out.len() < len {
                let want = len - out.len();
                // If `want` is a multiple of the packet size the device sends no short
                // packet, so we must ask for exactly that; otherwise round up so the final
                // short packet terminates the transfer.
                let req = if want >= CHUNK {
                    CHUNK
                } else {
                    want.div_ceil(mps) * mps
                };
                let mut buf = self.ep_in.allocate(req);
                buf.set_requested_len(req);
                let c = self.ep_in.transfer_blocking(buf, self.timeout);
                match c.status {
                    Ok(()) => {}
                    Err(nusb::transfer::TransferError::Cancelled) => return Err(Error::Timeout),
                    Err(nusb::transfer::TransferError::Stall) => {
                        let _ = self.ep_in.clear_halt().wait();
                        return Err(Error::Usb("bulk in stalled".into()));
                    }
                    Err(e) => return Err(Error::Usb(format!("bulk in: {e}"))),
                }
                let got = c.buffer.into_vec();
                if got.is_empty() {
                    continue;
                }
                out.extend_from_slice(&got);
            }
            if out.len() > len {
                self.leftover = out.split_off(len);
                warn!("device sent {} extra bytes", self.leftover.len());
            }
            Ok(out)
        }

        fn describe(&self) -> String {
            self.desc.clone()
        }
    }

    /// USB port reset of the first supported scanner (recovers a wedged device).
    pub fn reset_first() -> Result<()> {
        let found = list()?;
        let f = found.first().ok_or(Error::NoDevice)?;
        let dev = f
            .info
            .open()
            .wait()
            .map_err(|e| Error::Usb(e.to_string()))?;
        dev.reset()
            .wait()
            .map_err(|e| Error::Usb(format!("reset: {e}")))
    }

    /// Open the first supported scanner.
    pub fn open_first() -> Result<NikonUsb<UsbPipe>> {
        let found = list()?;
        let f = found.first().ok_or(Error::NoDevice)?;
        Ok(NikonUsb::new(UsbPipe::open(f)?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;

    /// A scripted pipe that checks framing.
    struct Scripted {
        written: Vec<Vec<u8>>,
        replies: VecDeque<Vec<u8>>,
    }
    impl BulkPipe for Scripted {
        fn write(&mut self, d: &[u8]) -> Result<()> {
            self.written.push(d.to_vec());
            Ok(())
        }
        fn read(&mut self, len: usize) -> Result<Vec<u8>> {
            let r = self.replies.pop_front().unwrap();
            assert_eq!(r.len(), len);
            Ok(r)
        }
        fn describe(&self) -> String {
            "scripted".into()
        }
    }

    #[test]
    fn data_out_framing() {
        let pipe = Scripted {
            written: vec![],
            replies: VecDeque::from(vec![vec![PHASE_OUT], vec![0; 8]]),
        };
        let mut t = NikonUsb::new(pipe);
        let pkt = crate::protocol::cmd::scan(&[1, 2, 3]);
        t.command(&pkt, 0).unwrap();
        let p = t.into_inner();
        assert_eq!(
            p.written,
            vec![vec![0x1b, 0, 0, 0, 3, 0], vec![0xd0], vec![1, 2, 3]]
        );
    }

    #[test]
    fn data_in_and_sense() {
        let pipe = Scripted {
            written: vec![],
            replies: VecDeque::from(vec![
                vec![PHASE_IN],
                vec![7; 13],
                vec![0, 2, 0x3a, 0, 0, 0, 0, 0],
            ]),
        };
        let mut t = NikonUsb::new(pipe);
        let (c, n) = crate::protocol::cmd::read_focus();
        let r = t.command(&c, n).unwrap();
        assert_eq!(r.data, vec![7; 13]);
        assert_eq!(r.sense.status(), crate::protocol::Status::NoDocument);
    }
}
