use crate::CPU_CLOCK_HZ;

const NTSC_GPU_CLOCK_HZ: u32 = 53_693_175;
const PAL_GPU_CLOCK_HZ: u32 = 53_203_425;

const IRQ_IDLE: u16 = 1 << 10;
const REACHED_TARGET: u16 = 1 << 11;
const REACHED_MAX: u16 = 1 << 12;

struct Timer {
    counter: u16,
    mode: u16,
    target: u16,
    fired: bool,
    sync_started: bool,
}

impl Timer {
    const fn new() -> Self {
        Self { counter: 0, mode: IRQ_IDLE, target: 0, fired: false, sync_started: false }
    }

    #[inline]
    fn tick<const INDEX: usize>(&mut self, blank: bool, entered_blank: bool, clock: bool) -> bool {
        if self.mode & 1 != 0 {
            let sync_mode = (self.mode >> 1) & 3;
            if INDEX == 2 {
                if matches!(sync_mode, 0 | 3) { return false; }
            } else {
                if entered_blank {
                    if matches!(sync_mode, 1 | 2) { self.counter = 0; }
                    if sync_mode == 3 { self.sync_started = true; }
                }
                if (sync_mode == 0 && blank)
                    || (sync_mode == 2 && !blank)
                    || (sync_mode == 3 && !self.sync_started)
                {
                    return false;
                }
            }
        }
        if !clock { return false; }
        self.counter = self.counter.wrapping_add(1);
        let target = self.counter == self.target;
        let maximum = self.counter == 0xffff;
        if !target && !maximum { return false; }
        if target {
            self.mode |= REACHED_TARGET;
            if self.mode & (1 << 3) != 0 {
                self.counter = 0;
            }
        }
        if maximum {
            self.mode |= REACHED_MAX;
        }
        let trigger = (target && self.mode & (1 << 4) != 0)
            || (maximum && self.mode & (1 << 5) != 0);
        if !trigger || (self.fired && self.mode & (1 << 6) == 0) { return false; }
        self.fired = true;
        if self.mode & (1 << 7) == 0 {
            true
        } else {
            self.mode ^= IRQ_IDLE;
            self.mode & IRQ_IDLE == 0
        }
    }
}

pub(crate) struct Timers {
    timers: [Timer; 3],
    cpu_divider: u8,
    gpu_fraction: u32,
    gpu_dot: u16,
    line: u16,
    odd_field: bool,
    pixel_phase: u8,
}

impl Timers {
    pub fn new() -> Self {
        Self {
            timers: [Timer::new(), Timer::new(), Timer::new()],
            cpu_divider: 0,
            gpu_fraction: 0,
            gpu_dot: 0,
            line: 0,
            odd_field: false,
            pixel_phase: 0,
        }
    }

    pub fn video_phase(&self, pal: bool, interlace: bool, high_resolution: bool) -> (bool, bool) {
        let visible_lines = if pal { 288 } else { 240 };
        // At 480 lines the active drawing parity is opposite the field flag.
        let odd_line = self.line < visible_lines && if interlace && high_resolution {
            !self.odd_field
        } else {
            self.line & 1 != 0
        };
        (!interlace || self.odd_field, odd_line)
    }

    #[inline]
    pub fn tick(&mut self, pal: bool, pixel_divider: u8) -> u16 {
        // One CPU clock per instruction until the CPU has cycle accounting.
        let (line_clocks, lines, visible_lines) = if pal { (3406, 314, 288) } else { (3413, 263, 240) };
        let hblank_start = line_clocks - 640;
        // Keep the video oscillators in the same time base as the 44.1 kHz SPU.
        let gpu_clock = if pal { PAL_GPU_CLOCK_HZ } else { NTSC_GPU_CLOCK_HZ };
        self.gpu_fraction += gpu_clock;
        let dots = if self.gpu_fraction >= 2 * CPU_CLOCK_HZ {
            self.gpu_fraction -= 2 * CPU_CLOCK_HZ;
            2
        } else {
            self.gpu_fraction -= CPU_CLOCK_HZ;
            1
        };
        let first_phase = self.pixel_phase + 1;
        let pixel_clock = first_phase + (dots - 1) >= pixel_divider;
        self.pixel_phase = if first_phase >= pixel_divider {
            dots - 1
        } else if pixel_clock {
            0
        } else {
            first_phase + (dots - 1)
        };

        let old_dot = self.gpu_dot;
        let new_dot = old_dot + u16::from(dots);
        let entered_hblank = old_dot < hblank_start && new_dot >= hblank_start;
        let entered_vblank = if new_dot >= line_clocks {
            self.gpu_dot = if dots == 2 && old_dot + 1 >= line_clocks { 1 } else { 0 };
            self.line = (self.line + 1) % lines;
            if self.line == 0 {
                self.odd_field = !self.odd_field;
            }
            self.line == visible_lines
        } else {
            self.gpu_dot = new_dot;
            false
        };

        self.cpu_divider = (self.cpu_divider + 1) & 7;
        let [timer0, timer1, timer2] = &mut self.timers;
        let irq0 = timer0.tick::<0>(
            self.gpu_dot >= hblank_start,
            entered_hblank,
            timer0.mode & 0x100 == 0 || pixel_clock,
        );
        let irq1 = timer1.tick::<1>(
            self.line >= visible_lines,
            entered_vblank,
            timer1.mode & 0x100 == 0 || entered_hblank,
        );
        let irq2 = timer2.tick::<2>(false, false, timer2.mode & 0x200 == 0 || self.cpu_divider == 0);
        let irq = u16::from(entered_vblank)
            | (u16::from(irq0) << 4)
            | (u16::from(irq1) << 5)
            | (u16::from(irq2) << 6);
        irq
    }

    pub fn read(&mut self, offset: u32) -> Option<u16> {
        let timer = self.timers.get_mut((offset / 16) as usize)?;
        match offset % 16 {
            0 => Some(timer.counter),
            4 => {
                let value = timer.mode;
                timer.mode &= !(REACHED_TARGET | REACHED_MAX);
                Some(value)
            }
            8 => Some(timer.target),
            _ => None,
        }
    }

    pub fn write(&mut self, offset: u32, value: u16) -> Option<()> {
        let timer = self.timers.get_mut((offset / 16) as usize)?;
        match offset % 16 {
            0 => timer.counter = value,
            4 => {
                timer.mode = (value & 0x3ff) | IRQ_IDLE;
                timer.counter = 0;
                timer.fired = false;
                timer.sync_started = false;
            }
            8 => timer.target = value,
            _ => return None,
        }
        Some(())
    }
}
