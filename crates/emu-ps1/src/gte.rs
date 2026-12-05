pub(crate) struct Gte {
    data: [u32; 32],
    control: [u32; 32],
}

const FLAG: usize = 31;
const SUMMARY_MASK: u32 = 0x7f87_e000;

impl Gte {
    pub fn new() -> Self {
        Self { data: [0; 32], control: [0; 32] }
    }

    pub fn read_data(&self, register: usize) -> u32 {
        match register {
            1 | 3 | 5 | 8..=11 => sign16(self.data[register]) as u32,
            7 | 16..=19 => self.data[register] & 0xffff,
            15 => self.data[14],
            28 | 29 => (0..3).fold(0, |rgb, i| {
                rgb | (((sign16(self.data[9 + i]) >> 7).clamp(0, 31) as u32) << (5 * i))
            }),
            _ => self.data[register],
        }
    }

    pub fn write_data(&mut self, register: usize, value: u32) {
        match register {
            15 => self.push_xy(value),
            28 => {
                for i in 0..3 {
                    self.data[9 + i] = ((value >> (i * 5)) & 31) << 7;
                }
            }
            29 | 31 => {}
            30 => {
                self.data[30] = value;
                self.data[31] = if value & 0x8000_0000 != 0 {
                    value.leading_ones()
                } else {
                    value.leading_zeros()
                };
            }
            _ => self.data[register] = value,
        }
    }

    pub fn read_control(&self, register: usize) -> u32 {
        self.control[register]
    }

    pub fn write_control(&mut self, register: usize, value: u32) {
        self.control[register] = match register {
            4 | 12 | 20 | 26 | 27 | 29 | 30 => sign16(value) as u32,
            FLAG => value & 0x7fff_f000,
            _ => value,
        };
        if register == FLAG {
            self.summarize_flags();
        }
    }

    pub fn execute(&mut self, opcode: u32) -> bool {
        let function = opcode & 63;
        if !matches!(function, 0x01 | 0x06 | 0x0c | 0x10 | 0x11 | 0x12 | 0x1b | 0x1e | 0x20 | 0x28 | 0x29 | 0x2a | 0x2d | 0x2e | 0x30 | 0x3d..=0x3f) {
            return false;
        }
        let shift = if opcode & (1 << 19) != 0 { 12 } else { 0 };
        let limit = opcode & (1 << 10) != 0;
        self.control[FLAG] = 0;
        match function {
            0x01 | 0x30 => {
                let vertices = if function == 0x01 { 1 } else { 3 };
                for i in 0..vertices {
                    self.project(i, shift, limit, i + 1 == vertices);
                }
            }
            0x06 => {
                let [[x0, y0], [x1, y1], [x2, y2]] = [12, 13, 14]
                    .map(|i| [sign16(self.data[i]), sign16(self.data[i] >> 16)]);
                self.set_mac0(x0 * (y1 - y2) + x1 * (y2 - y0) + x2 * (y0 - y1));
            }
            0x0c => {
                let [x, y, z] = self.vector(3);
                let [[d1, _, _], [_, d2, _], [_, _, d3]] = self.matrix(0);
                for (i, value) in [z * d2 - y * d3, x * d3 - z * d1, y * d1 - x * d2].into_iter().enumerate() {
                    self.set_mac_ir(i, value, shift, limit);
                }
            }
            0x10 | 0x11 | 0x2a => {
                let iterations = if function == 0x2a { 3 } else { 1 };
                for _ in 0..iterations {
                    let start = if function == 0x11 {
                        self.vector(3).map(|value| value << 12)
                    } else {
                        let color = self.data[if function == 0x2a { 20 } else { 6 }];
                        std::array::from_fn(|i| i64::from((color >> (i * 8)) & 255) << 16)
                    };
                    self.depth_cue_color(start, shift, limit);
                }
            }
            0x29 => {
                let color = self.data[6];
                let ir = self.vector(3);
                let base = std::array::from_fn(|channel| {
                    (i64::from((color >> (8 * channel)) & 0xff) * ir[channel]) << 4
                });
                self.depth_cue_color(base, shift, limit);
            }
            0x3d | 0x3e => {
                let factor = sign16(self.data[8]);
                for (channel, component) in self.vector(3).into_iter().enumerate() {
                    let base = if function == 0x3e {
                        i64::from(self.data[25 + channel] as i32) << shift
                    } else {
                        0
                    };
                    self.set_mac_ir(channel, base + component * factor, shift, limit);
                }
                self.push_color();
            }
            0x12 => {
                let select = ((opcode >> 17) & 3) as usize;
                if select == 3 || (opcode >> 13) & 3 == 2 {
                    // The reserved matrix and far-color path have hardware quirks.
                    return false;
                }
                let vector = self.vector(((opcode >> 15) & 3) as usize);
                let matrix = self.matrix([0, 8, 16][select]);
                let translation = match (opcode >> 13) & 3 {
                    0 => self.translation(5),
                    1 => self.translation(13),
                    _ => [0; 3],
                };
                self.multiply(matrix, vector, translation, shift, limit);
            }
            0x1b | 0x1e | 0x20 | 0x3f => {
                let count = if matches!(function, 0x20 | 0x3f) { 3 } else { 1 };
                let modulate = matches!(function, 0x1b | 0x3f);
                for i in 0..count {
                    self.multiply(self.matrix(8), self.vector(i), [0; 3], shift, limit);
                    self.multiply(self.matrix(16), self.vector(3), self.translation(13), shift, limit);
                    if modulate {
                        let color = self.data[6];
                        for (channel, ir) in self.vector(3).into_iter().enumerate() {
                            let component = i64::from((color >> (channel * 8)) & 255);
                            self.set_mac_ir(channel, (component * ir) << 4, shift, limit);
                        }
                    }
                    self.push_color();
                }
            }
            0x28 => {
                for (i, ir) in self.vector(3).into_iter().enumerate() {
                    self.set_mac_ir(i, ir * ir, shift, limit);
                }
            }
            0x2d | 0x2e => {
                let (start, scale) = if function == 0x2d { (17, 29) } else { (16, 30) };
                let depth: i64 = self.data[start..20].iter().map(|value| i64::from(value & 0xffff)).sum();
                let mac = depth * sign16(self.control[scale]);
                self.set_mac0(mac);
                self.data[7] = self.clamp(mac >> 12, 0, 0xffff, 18) as u32;
            }
            _ => unreachable!(),
        }
        self.summarize_flags();
        true
    }

    fn depth_cue_color(&mut self, base: [i64; 3], shift: u32, limit: bool) {
        let weight = sign16(self.data[8]);
        for (channel, base) in base.into_iter().enumerate() {
            let far = i64::from(self.control[21 + channel] as i32) << 12;
            let difference = self.wrap_mac(channel, far - base) >> shift;
            let delta = self.clamp(i64::from(difference as i32), -32768, 32767, 24 - channel);
            self.set_mac_ir(channel, base + weight * delta, shift, limit);
        }
        self.push_color();
    }

    fn push_color(&mut self) {
        let mut color = self.data[6] & 0xff00_0000;
        for channel in 0..3 {
            let value = i64::from((self.data[25 + channel] as i32) >> 4);
            color |= (self.clamp(value, 0, 255, 21 - channel) as u32) << (channel * 8);
        }
        self.data.copy_within(21..23, 20);
        self.data[22] = color;
    }

    fn project(&mut self, index: usize, shift: u32, limit: bool, last: bool) {
        let values = self.multiply(self.matrix(0), self.vector(index), self.translation(5), shift, limit);
        let depth = self.clamp(values[2] >> 12, 0, 0xffff, 18);
        self.data.copy_within(17..20, 16);
        self.data[19] = depth as u32;
        let h = i64::from(self.control[26] & 0xffff);
        let factor = if h >= depth * 2 {
            self.control[FLAG] |= 1 << 17;
            0x1ffff
        } else {
            // The PS1 uses a reciprocal approximation; direct rounding is an initial model.
            ((h * 0x10000 + depth / 2) / depth).min(0x1ffff)
        };
        let x = i64::from(self.control[24] as i32) + factor * sign16(self.data[9]);
        let y = i64::from(self.control[25] as i32) + factor * sign16(self.data[10]);
        self.check_mac0(x);
        self.check_mac0(y);
        let sx = self.clamp(x >> 16, -1024, 1023, 14) as u16;
        let sy = self.clamp(y >> 16, -1024, 1023, 13) as u16;
        self.push_xy(u32::from(sx) | (u32::from(sy) << 16));
        if last {
            let depth_cue = i64::from(self.control[28] as i32) + factor * sign16(self.control[27]);
            self.set_mac0(depth_cue);
            self.data[8] = self.clamp(depth_cue >> 12, 0, 4096, 12) as u32;
        }
    }

    fn vector(&self, index: usize) -> [i64; 3] {
        if index == 3 {
            return [9, 10, 11].map(|i| sign16(self.data[i]));
        }
        let xy = self.data[index * 2];
        [sign16(xy), sign16(xy >> 16), sign16(self.data[index * 2 + 1])]
    }

    fn matrix(&self, base: usize) -> [[i64; 3]; 3] {
        std::array::from_fn(|row| std::array::from_fn(|col| {
            let index = row * 3 + col;
            sign16(self.control[base + index / 2] >> ((index % 2) * 16))
        }))
    }

    fn translation(&self, base: usize) -> [i64; 3] {
        std::array::from_fn(|i| i64::from(self.control[base + i] as i32))
    }

    fn multiply(&mut self, matrix: [[i64; 3]; 3], vector: [i64; 3], translation: [i64; 3], shift: u32, limit: bool) -> [i64; 3] {
        let mut result = [0; 3];
        for (i, row) in matrix.into_iter().enumerate() {
            let mut mac = translation[i] << 12;
            for (coefficient, component) in row.into_iter().zip(vector) {
                mac = self.wrap_mac(i, mac + coefficient * component);
            }
            result[i] = mac;
            self.set_mac_ir(i, mac, shift, limit);
        }
        result
    }

    fn wrap_mac(&mut self, channel: usize, value: i64) -> i64 {
        if value >= 1 << 43 {
            self.control[FLAG] |= 1 << (30 - channel);
        } else if value < -(1 << 43) {
            self.control[FLAG] |= 1 << (27 - channel);
        }
        (value << 20) >> 20
    }

    fn set_mac_ir(&mut self, channel: usize, value: i64, shift: u32, limit: bool) {
        let mac = (self.wrap_mac(channel, value) >> shift) as i32;
        self.data[25 + channel] = mac as u32;
        let min = if limit { 0 } else { -32768 };
        self.data[9 + channel] = self.clamp(i64::from(mac), min, 32767, 24 - channel) as u32;
    }

    fn check_mac0(&mut self, value: i64) {
        if value > i64::from(i32::MAX) {
            self.control[FLAG] |= 1 << 16;
        } else if value < i64::from(i32::MIN) {
            self.control[FLAG] |= 1 << 15;
        }
    }

    fn set_mac0(&mut self, value: i64) {
        self.check_mac0(value);
        self.data[24] = value as u32;
    }

    fn clamp(&mut self, value: i64, min: i64, max: i64, flag: usize) -> i64 {
        let result = value.clamp(min, max);
        if value != result {
            self.control[FLAG] |= 1 << flag;
        }
        result
    }

    fn push_xy(&mut self, value: u32) {
        self.data.copy_within(13..15, 12);
        self.data[14] = value;
    }

    fn summarize_flags(&mut self) {
        self.control[FLAG] &= 0x7fff_ffff;
        if self.control[FLAG] & SUMMARY_MASK != 0 {
            self.control[FLAG] |= 1 << 31;
        }
    }
}

fn sign16(word: u32) -> i64 {
    i64::from(word as i16)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gte_dcpl_interpolates_the_modulated_color_towards_the_far_color() {
        let mut gte = Gte::new();
        gte.write_data(6, 0x2940_6080);
        gte.write_data(8, 2048);
        for channel in 0..3 {
            gte.write_data(9 + channel, 4096);
            gte.write_control(21 + channel, 0);
        }
        assert!(gte.execute(0x4a68_0029));
        assert_eq!(gte.read_data(22), 0x2920_3040);
    }
}
