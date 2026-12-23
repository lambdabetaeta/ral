//! A reading climbs a ladder of rungs, each told once per excursion; a fall
//! below a rung re-arms it.

/// The level a reading has last been weighed at.
#[derive(Debug, Default)]
pub(crate) struct Latch(u32);

impl Latch {
    /// The highest rung of `ladder` that `level` newly reaches, recorded; a
    /// lower level lowers the latch, re-arming the rungs above it.
    pub(crate) fn climb(&mut self, ladder: &[u32], level: u32) -> Option<u32> {
        let told = std::mem::replace(&mut self.0, level);
        ladder
            .iter()
            .copied()
            .rfind(|&rung| told < rung && rung <= level)
    }

    /// A one-rung ladder: whether `over` newly holds.
    pub(crate) fn cross(&mut self, over: bool) -> bool {
        self.climb(&[1], u32::from(over)).is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LADDER: &[u32] = &[50, 90];

    #[test]
    fn a_rung_is_told_once_until_a_fall_below_it_rearms_it() {
        // A first reading past two rungs tells the higher alone.
        for (readings, told) in [
            (
                &[49, 50, 70, 95, 96][..],
                &[None, Some(50), None, Some(90), None][..],
            ),
            (
                &[95, 60, 91, 10, 55],
                &[Some(90), None, Some(90), None, Some(50)],
            ),
        ] {
            let mut latch = Latch::default();
            let climbed: Vec<_> = readings.iter().map(|&at| latch.climb(LADDER, at)).collect();
            assert_eq!(climbed, told);
        }
    }
}
