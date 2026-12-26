//! How coarse an image came out, which H.264 says where each slice begins.
//!
//! Only what our encoders produce is understood: one image per frame, without
//! B slices or weights. Of anything else, nothing is known.

const SLICE: u8 = 1;
const IDR_SLICE: u8 = 5;
const SPS: u8 = 7;
const PPS: u8 = 8;
/// The profiles whose SPS has no more fields: Baseline, Main and Extended.
const PLAIN_PROFILES: [u32; 3] = [66, 77, 88];
/// More than enough for the fields that are read.
const HEADER: usize = 64;

/// What is needed to read the start of a slice.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Layout {
    frame_num_bits: u32,
    /// `None` if the slices do not say their order.
    order_bits: Option<u32>,
    order_has_delta: bool,
    cabac: bool,
    redundant: bool,
    weighted: bool,
    first_quantizer: i32,
}

impl Layout {
    /// From the units of an SPS and a PPS.
    pub(crate) fn read(units: &[(u8, &[u8])]) -> Option<Self> {
        let unit = |wanted| units.iter().find(|(kind, _)| *kind == wanted);
        let mut sps = Bits::of(unit(SPS)?.1)?;
        let profile = sps.fixed(8)?;
        if !PLAIN_PROFILES.contains(&profile) {
            return None;
        }
        // Constraints, level and number.
        sps.fixed(16)?;
        sps.number()?;
        let frame_num_bits = field_bits(sps.number()?)?;
        let order_bits = match sps.number()? {
            0 => Some(field_bits(sps.number()?)?),
            2 => None,
            _ => return None,
        };
        // References, whether there are gaps, width and height.
        sps.number()?;
        sps.flag()?;
        sps.number()?;
        sps.number()?;
        let whole_frames = sps.flag()?;

        let mut pps = Bits::of(unit(PPS)?.1)?;
        // Its number, and that of the SPS.
        pps.number()?;
        pps.number()?;
        let cabac = pps.flag()?;
        let order_has_delta = pps.flag()?;
        let one_group = pps.number()? == 0;
        if !whole_frames || !one_group {
            return None;
        }
        // References of P and B images.
        pps.number()?;
        pps.number()?;
        let weighted = pps.flag()?;
        pps.fixed(2)?;
        let first_quantizer = pps.signed()?.checked_add(26)?;
        // The other quantizer, the one of the colour, and two flags.
        pps.signed()?;
        pps.signed()?;
        pps.fixed(2)?;
        let redundant = pps.flag()?;
        Some(Self {
            frame_num_bits,
            order_bits,
            order_has_delta,
            cabac,
            redundant,
            weighted,
            first_quantizer,
        })
    }

    /// The quantizer that the coarsest slice of an image starts with.
    pub(crate) fn quantizer(&self, units: &[(u8, &[u8])]) -> Option<u32> {
        let slices = units.iter().filter(|u| matches!(u.0, SLICE | IDR_SLICE));
        let quantizers = slices.map(|(kind, bytes)| self.slice(*kind, bytes));
        quantizers.collect::<Option<Vec<_>>>()?.into_iter().max()
    }

    fn slice(&self, kind: u8, unit: &[u8]) -> Option<u32> {
        let mut bits = Bits::of(unit)?;
        // The first block.
        bits.number()?;
        let intra = match bits.number()? % 5 {
            0 => false,
            2 => true,
            _ => return None,
        };
        // The PPS.
        bits.number()?;
        bits.fixed(self.frame_num_bits)?;
        if kind == IDR_SLICE {
            bits.number()?;
        }
        if let Some(order_bits) = self.order_bits {
            bits.fixed(order_bits)?;
            if self.order_has_delta {
                bits.signed()?;
            }
        }
        if self.redundant {
            bits.number()?;
        }
        if !intra {
            if self.weighted {
                return None;
            }
            // How many references, if not as usual, and their order.
            if bits.flag()? {
                bits.number()?;
            }
            if bits.flag()? {
                while bits.number()? != 3 {
                    bits.number()?;
                }
            }
        }
        if bits.is_reference {
            if kind == IDR_SLICE {
                bits.fixed(2)?;
            } else if bits.flag()? {
                loop {
                    match bits.number()? {
                        0 => break,
                        5 => {}
                        3 => {
                            bits.number()?;
                            bits.number()?;
                        }
                        _ => {
                            bits.number()?;
                        }
                    }
                }
            }
        }
        if self.cabac && !intra {
            bits.number()?;
        }
        let quantizer = self.first_quantizer.checked_add(bits.signed()?)?;
        u32::try_from(quantizer).ok().filter(|qp| *qp <= 51)
    }
}

/// From how the SPS gives it.
fn field_bits(minus_4: u32) -> Option<u32> {
    (minus_4 <= 12).then_some(minus_4 + 4)
}

/// The fields of a unit. Every read fails past the end.
struct Bits {
    bytes: Vec<u8>,
    at: usize,
    is_reference: bool,
}

impl Bits {
    /// From its start code on.
    fn of(unit: &[u8]) -> Option<Self> {
        let first = unit.iter().position(|byte| *byte == 1)? + 1;
        let (header, rest) = unit.get(first..)?.split_first()?;
        let mut bytes = Vec::with_capacity(HEADER);
        let mut zeros = 0;
        for &byte in rest.iter().take(HEADER) {
            // After two zeros, a 3 is there only to avoid a start code.
            if zeros >= 2 && byte == 3 {
                zeros = 0;
                continue;
            }
            zeros = if byte == 0 { zeros + 1 } else { 0 };
            bytes.push(byte);
        }
        Some(Self {
            bytes,
            at: 0,
            is_reference: header & 0x60 != 0,
        })
    }

    fn flag(&mut self) -> Option<bool> {
        let byte = self.bytes.get(self.at / 8)?;
        let bit = byte >> (7 - self.at % 8) & 1;
        self.at += 1;
        Some(bit == 1)
    }

    fn fixed(&mut self, count: u32) -> Option<u32> {
        (0..count).try_fold(0, |value, _| Some(value << 1 | u32::from(self.flag()?)))
    }

    /// `ue(v)` in the standard.
    fn number(&mut self) -> Option<u32> {
        let mut zeros = 0;
        while !self.flag()? {
            zeros += 1;
        }
        (zeros < 32).then_some(())?;
        Some((1 << zeros) - 1 + self.fixed(zeros)?)
    }

    /// `se(v)` in the standard.
    fn signed(&mut self) -> Option<i32> {
        let number = i64::from(self.number()?);
        let half = (number + 1) / 2;
        i32::try_from(if number % 2 == 1 { half } else { -half }).ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Writes the fields of a unit.
    #[derive(Default)]
    struct Pen(Vec<bool>);

    impl Pen {
        fn fixed(mut self, count: u32, value: u32) -> Self {
            self.0.extend((0..count).rev().map(|i| value >> i & 1 == 1));
            self
        }

        fn number(self, value: u32) -> Self {
            let bits = (value + 1).ilog2();
            self.fixed(bits, 0).fixed(bits + 1, value + 1)
        }

        fn signed(self, value: i64) -> Self {
            let number = if value > 0 { 2 * value - 1 } else { -2 * value };
            self.number(number as u32)
        }

        /// With its start code, its header, and more after the fields.
        fn unit(self, header: u8) -> (u8, Vec<u8>) {
            let mut unit = vec![0, 0, 0, 1, header];
            let mut zeros = 0;
            let filled = self.fixed(8, 0xb5).0;
            for bits in filled.chunks(8) {
                let bit = |i| u8::from(bits.get(i) == Some(&true)) << (7 - i);
                let byte = (0..8).map(bit).sum();
                if zeros == 2 && byte <= 3 {
                    unit.push(3);
                    zeros = 0;
                }
                zeros = if byte == 0 { zeros + 1 } else { 0 };
                unit.push(byte);
            }
            (header & 0x1f, unit)
        }
    }

    fn borrowed(units: &[(u8, Vec<u8>)]) -> Vec<(u8, &[u8])> {
        units
            .iter()
            .map(|(kind, bytes)| (*kind, &bytes[..]))
            .collect()
    }

    fn sps(profile: u32, order: u32, whole_frames: u32) -> (u8, Vec<u8>) {
        let pen = Pen::default().fixed(8, profile).fixed(16, 40).number(0);
        let pen = pen.number(4).number(order);
        let pen = if order == 0 { pen.number(2) } else { pen };
        let pen = pen.number(1).fixed(1, 0).number(119).number(67);
        pen.fixed(1, whole_frames).unit(0x67)
    }

    fn pps(cabac: u32, weighted: u32, quantizer: i64, redundant: u32) -> (u8, Vec<u8>) {
        let pen = Pen::default()
            .number(0)
            .number(0)
            .fixed(1, cabac)
            .fixed(1, 0);
        let pen = pen
            .number(0)
            .number(0)
            .number(0)
            .fixed(1, weighted)
            .fixed(2, 0);
        let pen = pen.signed(quantizer - 26).signed(0).signed(-2).fixed(2, 2);
        pen.fixed(1, redundant).unit(0x68)
    }

    fn layout(sps: (u8, Vec<u8>), pps: (u8, Vec<u8>)) -> Option<Layout> {
        Layout::read(&borrowed(&[sps, pps]))
    }

    /// A slice as the hardware writes it, without order.
    fn hardware_slice(delta: i64) -> (u8, Vec<u8>) {
        let pen = Pen::default().number(0).number(5).number(0).fixed(8, 200);
        pen.fixed(2, 0).fixed(1, 0).signed(delta).unit(0x41)
    }

    #[test]
    fn slices_say_their_quantizer() {
        let layout = layout(sps(66, 2, 1), pps(0, 0, 30, 0)).unwrap();
        for delta in [-30, -4, 0, 1, 21] {
            let units = [hardware_slice(delta)];
            let quantizer = layout.quantizer(&borrowed(&units));
            assert_eq!(quantizer, Some((30 + delta) as u32));
        }
        // An IDR one, with its number and two flags.
        let key = Pen::default().number(0).number(7).number(0).fixed(8, 0);
        let key = [key.number(3).fixed(2, 0).signed(-4).unit(0x65)];
        assert_eq!(layout.quantizer(&borrowed(&key)), Some(26));
    }

    #[test]
    fn optional_fields_are_skipped() {
        let layout = layout(sps(77, 0, 1), pps(1, 0, 26, 1)).unwrap();
        let start = || Pen::default().number(0).number(0).number(0).fixed(8, 0);
        // The order, a redundant count, how many references, and their order.
        let start = || start().fixed(6, 0).number(0).fixed(1, 1).number(2);
        let start = || start().fixed(1, 1).number(0).number(9).number(3);
        // What to do with the references, and the model of CABAC.
        let marks = |pen: Pen| pen.fixed(1, 1).number(3).number(8).number(1).number(5);
        let whole = marks(start()).number(1).number(7).number(0).number(2);
        let units = [whole.signed(9).unit(0x41)];
        assert_eq!(layout.quantizer(&borrowed(&units)), Some(35));
        // One that nothing refers to has no marks.
        let units = [start().number(2).signed(9).unit(0x01)];
        assert_eq!(layout.quantizer(&borrowed(&units)), Some(35));
    }

    #[test]
    fn what_avoids_start_codes_is_not_part_of_the_fields() {
        // Two bytes of zeros, and then one that is too small.
        let pen = Pen::default().fixed(8, 66).fixed(16, 0).number(63);
        let pen = pen.number(4).number(2).number(1).fixed(1, 0);
        let sps = pen.number(119).number(67).fixed(1, 1).unit(0x67);
        assert_eq!(sps.1[5..10], [66, 0, 0, 3, 2]);
        let expected = layout(self::sps(66, 2, 1), pps(0, 0, 30, 0));
        assert!(expected.is_some());
        assert_eq!(layout(sps, pps(0, 0, 30, 0)), expected);
    }

    #[test]
    fn the_coarsest_slice_counts() {
        let layout = layout(sps(66, 2, 1), pps(0, 0, 26, 0)).unwrap();
        let units = [hardware_slice(0), hardware_slice(9), hardware_slice(3)];
        assert_eq!(layout.quantizer(&borrowed(&units)), Some(35));
    }

    #[test]
    fn nothing_is_said_of_what_is_not_understood() {
        assert!(layout(sps(66, 2, 1), pps(0, 0, 26, 0)).is_some());
        assert_eq!(layout(sps(100, 2, 1), pps(0, 0, 26, 0)), None);
        assert_eq!(layout(sps(66, 1, 1), pps(0, 0, 26, 0)), None);
        assert_eq!(layout(sps(66, 2, 0), pps(0, 0, 26, 0)), None);
        let weighted = layout(sps(66, 2, 1), pps(0, 1, 26, 0)).unwrap();
        assert_eq!(weighted.quantizer(&borrowed(&[hardware_slice(0)])), None);
        let plain = layout(sps(66, 2, 1), pps(0, 0, 26, 0)).unwrap();
        // A B slice, one out of range, none, and one cut short.
        let b = Pen::default().number(0).number(1).unit(0x41);
        for units in [vec![b], vec![hardware_slice(26)], vec![]] {
            assert_eq!(plain.quantizer(&borrowed(&units)), None);
        }
        let (kind, whole) = hardware_slice(0);
        for length in 0..7 {
            assert_eq!(plain.quantizer(&[(kind, &whole[..length])]), None);
        }
        // The largest number that can be written, at both ends.
        let most = i64::from(i32::MAX);
        assert_eq!(layout(sps(66, 2, 1), pps(0, 0, 26 + most, 0)), None);
        for (first, delta) in [(most, most), (26 - most, -most)] {
            let far = layout(sps(66, 2, 1), pps(0, 0, first, 0)).unwrap();
            assert_eq!(far.quantizer(&borrowed(&[hardware_slice(delta)])), None);
        }
        assert_eq!(Layout::read(&[]), None);
        assert_eq!(plain.quantizer(&[(1, &[0; 200])]), None);
    }
}
