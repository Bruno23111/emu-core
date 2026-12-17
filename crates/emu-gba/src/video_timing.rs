pub(super) const DISPSTAT: u32 = 0x0400_0004;
pub(super) const VCOUNT: u32 = 0x0400_0006;
const SCANLINE_CYCLES: u32 = 1232;
const HBLANK_START: u32 = 1006;
const VBLANK_START: u16 = 160;
const VBLANK_END: u16 = 227;
const SCANLINES: u16 = 228;
pub(super) const FRAME_CYCLES: u32 = SCANLINE_CYCLES * SCANLINES as u32;

#[derive(Default)]
pub(super) struct VideoTiming {
    control: u16,
    line: u16,
    line_cycle: u32,
}

impl VideoTiming {
    pub(super) fn read(&self, address: u32) -> Option<u16> {
        match address {
            DISPSTAT => Some(self.control | self.status()),
            VCOUNT => Some(self.line),
            _ => None,
        }
    }

    pub(super) fn write(&mut self, address: u32, value: u16, mask: u16) -> Option<u16> {
        match address {
            DISPSTAT => {
                let previous_status = self.status();
                let mask = mask & 0xff38;
                self.control = (self.control & !mask) | (value & mask);
                Some(self.new_requests(previous_status))
            }
            VCOUNT => Some(0), // Read-only.
            _ => None,
        }
    }

    // The caller advances by at most two LCD clocks per interpreted instruction.
    // A step can cross at most one blanking or scanline boundary.
    pub(super) fn advance(&mut self, cycles: u32) -> u16 {
        let next_cycle = self.line_cycle + cycles;
        if next_cycle < SCANLINE_CYCLES
            && (self.line_cycle >= HBLANK_START || next_cycle < HBLANK_START)
        {
            self.line_cycle = next_cycle;
            return 0;
        }
        let previous_status = self.status();
        self.line_cycle = next_cycle;
        if self.line_cycle >= SCANLINE_CYCLES {
            self.line_cycle -= SCANLINE_CYCLES;
            self.line = (self.line + 1) % SCANLINES;
        }
        self.new_requests(previous_status)
    }

    fn status(&self) -> u16 {
        let vblank = (VBLANK_START..VBLANK_END).contains(&self.line);
        let hblank = self.line_cycle >= HBLANK_START;
        let match_line = self.line == self.control >> 8;
        u16::from(vblank) | (u16::from(hblank) << 1) | (u16::from(match_line) << 2)
    }

    fn new_requests(&self, previous_status: u16) -> u16 {
        self.status() & !previous_status & (self.control >> 3)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reports_blanking_edges_and_requests_enabled_interrupts() {
        let mut timing = VideoTiming {
            line: 159,
            line_cycle: HBLANK_START - 1,
            ..VideoTiming::default()
        };
        assert_eq!(timing.write(DISPSTAT, 0xa0ff, u16::MAX), Some(0));
        assert_eq!(timing.read(DISPSTAT), Some(0xa038));
        assert_eq!(timing.advance(2), 2);
        assert_eq!(timing.read(DISPSTAT), Some(0xa03a));

        timing.line_cycle = SCANLINE_CYCLES - 1;
        assert_eq!(timing.advance(2), 5);
        assert_eq!(timing.read(VCOUNT), Some(160));
        assert_eq!(timing.read(DISPSTAT), Some(0xa03d));

        timing.line = 226;
        timing.line_cycle = SCANLINE_CYCLES - 1;
        assert_eq!(timing.advance(1), 0);
        assert_eq!(timing.read(VCOUNT), Some(227));
        assert_eq!(timing.read(DISPSTAT), Some(0xa038));

        timing.line_cycle = SCANLINE_CYCLES - 1;
        assert_eq!(timing.advance(1), 0);
        assert_eq!(timing.read(VCOUNT), Some(0));
    }
}
