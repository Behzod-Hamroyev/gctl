//! hidraw discovery and raw report I/O.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::time::Duration;

pub const LOGITECH_VENDOR_ID: u16 = 0x046d;
pub const REPORT_SHORT: u8 = 0x10;
pub const REPORT_LONG: u8 = 0x11;
pub const LONG_LEN: usize = 20;

/// A hidraw node that belongs to a Logitech device and carries HID++ reports.
#[derive(Debug, Clone)]
pub struct HidrawInfo {
    pub path: PathBuf,
    pub name: String,
    pub vendor: u16,
    pub product: u16,
}

/// List Logitech hidraw nodes whose report descriptor declares the HID++
/// long report (ID 0x11). Nodes are returned whether or not we may open them.
pub fn enumerate() -> io::Result<Vec<HidrawInfo>> {
    let mut found = Vec::new();
    for entry in fs::read_dir("/sys/class/hidraw")? {
        let entry = entry?;
        let sys = entry.path();
        let Some(info) = read_info(&sys, &entry.file_name().to_string_lossy()) else {
            continue;
        };
        if info.vendor != LOGITECH_VENDOR_ID {
            continue;
        }
        let rdesc = fs::read(sys.join("device/report_descriptor")).unwrap_or_default();
        if !declares_report_id(&rdesc, REPORT_LONG) {
            continue;
        }
        found.push(info);
    }
    found.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(found)
}

fn read_info(sys: &Path, node: &str) -> Option<HidrawInfo> {
    let uevent = fs::read_to_string(sys.join("device/uevent")).ok()?;
    let mut name = String::new();
    let mut ids = None;
    for line in uevent.lines() {
        if let Some(v) = line.strip_prefix("HID_NAME=") {
            name = v.to_string();
        } else if let Some(v) = line.strip_prefix("HID_ID=") {
            // BUS:VENDOR:PRODUCT, all hex.
            let mut parts = v.split(':').skip(1);
            let vendor = u32::from_str_radix(parts.next()?, 16).ok()? as u16;
            let product = u32::from_str_radix(parts.next()?, 16).ok()? as u16;
            ids = Some((vendor, product));
        }
    }
    let (vendor, product) = ids?;
    Some(HidrawInfo {
        path: PathBuf::from("/dev").join(node),
        name,
        vendor,
        product,
    })
}

/// Walk the HID report descriptor items looking for `Report ID (id)`.
fn declares_report_id(rdesc: &[u8], id: u8) -> bool {
    let mut i = 0;
    while i < rdesc.len() {
        let prefix = rdesc[i];
        if prefix == 0xfe {
            // Long item: next byte is the data size.
            let Some(&size) = rdesc.get(i + 1) else { break };
            i += 3 + size as usize;
            continue;
        }
        let size = match prefix & 0x03 {
            3 => 4,
            n => n as usize,
        };
        if prefix & 0xfc == 0x84 && size == 1 && rdesc.get(i + 1) == Some(&id) {
            return true;
        }
        i += 1 + size;
    }
    false
}

/// Product ID of a hidraw node given its `/dev/hidrawN` path.
pub fn product_id_of(path: &Path) -> Option<u16> {
    let node = path.file_name()?.to_string_lossy().to_string();
    let info = read_info(&Path::new("/sys/class/hidraw").join(&node), &node)?;
    Some(info.product)
}

/// Something that carries HID++ reports to and from one device: a hidraw
/// node, or a simulated mouse.
pub trait Transport {
    fn write(&mut self, report: &[u8]) -> io::Result<()>;

    /// Read one input report, or `None` if nothing arrives within `timeout`.
    fn read(&mut self, timeout: Duration) -> io::Result<Option<Vec<u8>>>;

    /// Discard any reports already queued (stale notifications).
    fn drain(&mut self) -> io::Result<()> {
        while self.read(Duration::ZERO)?.is_some() {}
        Ok(())
    }
}

/// An open hidraw node.
pub struct Channel {
    file: File,
}

impl Channel {
    pub fn open(path: &Path) -> io::Result<Self> {
        let file = OpenOptions::new().read(true).write(true).open(path)?;
        Ok(Self { file })
    }

}

impl Transport for Channel {
    fn write(&mut self, report: &[u8]) -> io::Result<()> {
        self.file.write_all(report)
    }

    fn read(&mut self, timeout: Duration) -> io::Result<Option<Vec<u8>>> {
        let mut pfd = libc::pollfd {
            fd: self.file.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        let ms = timeout.as_millis().min(i32::MAX as u128) as i32;
        // SAFETY: pfd is a valid pollfd for the lifetime of the call.
        let rc = unsafe { libc::poll(&mut pfd, 1, ms) };
        if rc < 0 {
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::Interrupted {
                return Ok(None);
            }
            return Err(err);
        }
        if rc == 0 {
            return Ok(None);
        }
        if pfd.revents & (libc::POLLERR | libc::POLLHUP) != 0 {
            return Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "device disconnected",
            ));
        }
        let mut buf = [0u8; 64];
        let n = self.file.read(&mut buf)?;
        Ok(Some(buf[..n].to_vec()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_report_id_in_descriptor() {
        // Usage Page (FF00), Usage (2), Collection, Report ID (0x11), ...
        let rdesc = [0x06, 0x00, 0xff, 0x09, 0x02, 0xa1, 0x01, 0x85, 0x11, 0xc0];
        assert!(declares_report_id(&rdesc, 0x11));
        assert!(!declares_report_id(&rdesc, 0x10));
    }

    #[test]
    fn does_not_match_report_id_inside_item_data() {
        // Usage Page with data bytes 0x85 0x11 must not be read as an item.
        let rdesc = [0x06, 0x85, 0x11, 0xc0];
        assert!(!declares_report_id(&rdesc, 0x11));
    }
}
