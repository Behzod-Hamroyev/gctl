//! Known Logitech G mice, by product ID.
//!
//! "Tested" means someone has run this software against the real mouse.
//! Everything else on the list uses the same HID++ 2.0 features (per the
//! libratbag device database) and is expected to work, but has only been
//! exercised against the simulated mice in [`crate::mock`].

pub struct Model {
    pub name: &'static str,
    /// Product IDs: `c0xx` over USB cable, `40xx` through a Lightspeed
    /// receiver, `b0xx` over Bluetooth.
    pub pids: &'static [u16],
    pub tested: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Support {
    /// Confirmed on real hardware.
    Tested,
    /// A known model that nobody has confirmed yet.
    Untested,
    /// Not on the list at all.
    Unknown,
}

pub const MODELS: &[Model] = &[
    Model { name: "G304 / G305 Lightspeed", pids: &[0x4074], tested: true },
    Model { name: "G102 LIGHTSYNC", pids: &[0xc092], tested: true },
    Model { name: "G102 / G203", pids: &[0xc084, 0xc09d], tested: false },
    Model { name: "G303", pids: &[0xc080], tested: false },
    Model { name: "G303 Shroud Edition", pids: &[0xc097], tested: false },
    Model { name: "G402", pids: &[0xc07e], tested: false },
    Model { name: "G403", pids: &[0xc083], tested: false },
    Model { name: "G403 Wireless", pids: &[0x405d, 0xc082], tested: false },
    Model { name: "G403 Hero", pids: &[0xc08f], tested: false },
    Model { name: "G502 Proteus Core", pids: &[0xc07d], tested: false },
    Model { name: "G502 Proteus Spectrum", pids: &[0xc332], tested: false },
    Model { name: "G502 Hero", pids: &[0xc08b], tested: false },
    Model { name: "G502 Lightspeed", pids: &[0x407f, 0xc08d], tested: false },
    Model { name: "G502 X", pids: &[0xc099], tested: false },
    Model { name: "G502 X Lightspeed", pids: &[0xc098, 0x409f], tested: false },
    Model { name: "G502 X Plus", pids: &[0x4099, 0xc095], tested: false },
    Model { name: "G603", pids: &[0x406c, 0xb01c], tested: false },
    Model { name: "G604", pids: &[0x4085, 0xb024], tested: false },
    Model { name: "G703", pids: &[0xc087, 0x4070], tested: false },
    Model { name: "G703 Hero", pids: &[0x4086, 0xc090], tested: false },
    Model { name: "G705", pids: &[0xc096, 0x409d, 0xb02e], tested: false },
    Model { name: "G900", pids: &[0xc081, 0x4053], tested: false },
    Model { name: "G903", pids: &[0xc086, 0x4067], tested: false },
    Model { name: "G903 Hero", pids: &[0xc091, 0x4087], tested: false },
    Model { name: "G Pro (wired)", pids: &[0xc085, 0xc08c], tested: false },
    Model { name: "G Pro Wireless", pids: &[0x4079, 0xc088], tested: false },
    Model { name: "G Pro X Superlight", pids: &[0x4093, 0xc094], tested: false },
    Model { name: "MX518", pids: &[0xc08e], tested: false },
];

pub fn lookup(product_id: u16) -> Option<&'static Model> {
    MODELS.iter().find(|m| m.pids.contains(&product_id))
}

pub fn support(product_id: u16) -> Support {
    match lookup(product_id) {
        Some(m) if m.tested => Support::Tested,
        Some(_) => Support::Untested,
        None => Support::Unknown,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn product_ids_are_unique() {
        let mut all: Vec<u16> = MODELS.iter().flat_map(|m| m.pids.iter().copied()).collect();
        let before = all.len();
        all.sort_unstable();
        all.dedup();
        assert_eq!(all.len(), before);
    }

    #[test]
    fn support_levels() {
        assert_eq!(support(0x4074), Support::Tested);
        assert_eq!(support(0xc092), Support::Tested);
        assert_eq!(support(0xc08b), Support::Untested);
        assert_eq!(support(0x1234), Support::Unknown);
    }
}
