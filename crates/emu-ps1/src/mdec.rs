const ZIGZAG: [usize; 64] = [
    0, 1, 8, 16, 9, 2, 3, 10, 17, 24, 32, 25, 18, 11, 4, 5,
    12, 19, 26, 33, 40, 48, 41, 34, 27, 20, 13, 6, 7, 14, 21, 28,
    35, 42, 49, 56, 57, 50, 43, 36, 29, 22, 15, 23, 30, 37, 44, 51,
    58, 59, 52, 45, 38, 31, 39, 46, 53, 60, 61, 54, 47, 55, 62, 63,
];

pub(crate) struct Mdec {
    command: u32,
    remaining: u16,
    input: Vec<u16>,
    output: Vec<u8>,
    cursor: usize,
    dma_in: bool,
    dma_out: bool,
    quant_y: [u8; 64],
    quant_uv: [u8; 64],
    scale: [i32; 64],
}

impl Mdec {
    pub fn new() -> Self {
        Self {
            command: 0,
            remaining: 0,
            input: Vec::new(),
            output: Vec::new(),
            cursor: 0,
            dma_in: false,
            dma_out: false,
            quant_y: [0; 64],
            quant_uv: [0; 64],
            scale: [0; 64],
        }
    }

    pub fn control(&mut self, word: u32) {
        if word & (1 << 31) != 0 {
            self.command = 0;
            self.remaining = 0;
            self.input.clear();
            self.output.clear();
            self.cursor = 0;
        }
        self.dma_in = word & (1 << 30) != 0;
        self.dma_out = word & (1 << 29) != 0;
    }

    pub fn status(&self) -> u32 {
        let full = self.output.len() > self.cursor;
        let block = if full && self.depth() >= 2 {
            let words_per_block = if self.depth() == 2 { 48 } else { 32 };
            (self.cursor / 4 / words_per_block) as u32 & 3
        } else {
            4
        };
        (u32::from(!full) << 31)
            | (u32::from(self.remaining != 0 || full) << 29)
            | (u32::from(self.dma_in) << 28)
            | (u32::from(self.dma_out && full) << 27)
            | ((self.command >> 2) & 0x0780_0000)
            | (block << 16)
            | u32::from(self.remaining.wrapping_sub(1))
    }

    pub fn dma_in_ready(&self) -> bool {
        self.dma_in
    }

    pub fn dma_out_ready(&self) -> bool {
        self.dma_out && self.cursor < self.output.len()
    }

    pub fn output_words(&self) -> usize {
        (self.output.len() - self.cursor) / 4
    }

    pub fn read(&mut self, dma: bool) -> u32 {
        if self.cursor == self.output.len() {
            return 0;
        }
        let offset = if !dma && self.depth() >= 2 {
            let row_bytes = if self.depth() == 2 { 24 } else { 16 };
            let block_bytes = 8 * row_bytes;
            let block = self.cursor / block_bytes;
            let within = self.cursor % block_bytes;
            let row = (block % 4 / 2) * 8 + within / row_bytes;
            let col = (block % 2) * row_bytes + within % row_bytes;
            block / 4 * 4 * block_bytes + row * row_bytes * 2 + col
        } else {
            self.cursor
        };
        self.cursor += 4;
        u32::from_le_bytes(self.output[offset..offset + 4].try_into().unwrap())
    }

    pub fn write(&mut self, word: u32) {
        if self.remaining == 0 {
            self.command = word;
            self.remaining = match word >> 29 {
                1 => word as u16,
                2 => 16 + ((word & 1) as u16) * 16,
                3 => 32,
                _ => 0,
            };
            self.input.clear();
            if word >> 29 == 1 {
                self.output.clear();
                self.cursor = 0;
            }
            return;
        }
        self.input.extend([word as u16, (word >> 16) as u16]);
        self.remaining -= 1;
        if self.remaining != 0 {
            return;
        }
        match self.command >> 29 {
            1 => self.decode(),
            2 => {
                let bytes = self.input.iter().flat_map(|word| word.to_le_bytes());
                for (destination, value) in self.quant_y.iter_mut().chain(&mut self.quant_uv).zip(bytes) {
                    *destination = value;
                }
            }
            3 => {
                for (value, &word) in self.scale.iter_mut().zip(&self.input) {
                    *value = i32::from(word as i16 >> 3);
                }
            }
            _ => unreachable!(),
        }
    }

    fn depth(&self) -> u32 {
        (self.command >> 27) & 3
    }

    fn decode(&mut self) {
        let depth = self.depth();
        let bias = if self.command & (1 << 26) == 0 { 128 } else { 0 };
        let mut input = self.input.iter().copied();
        if depth < 2 {
            while let Some(block) = decode_block(&mut input, &self.quant_y, &self.scale) {
                let pixels = block.map(|value| (value.clamp(-128, 127) + bias) as u8);
                if depth == 0 {
                    self.output.extend(pixels.chunks_exact(2).map(|pair| (pair[0] >> 4) | (pair[1] & 0xf0)));
                } else {
                    self.output.extend(pixels);
                }
            }
            return;
        }

        let alpha = ((self.command >> 25) & 1) as u16 * 0x8000;
        'macroblocks: while let Some(cr) = decode_block(&mut input, &self.quant_uv, &self.scale) {
            let Some(cb) = decode_block(&mut input, &self.quant_uv, &self.scale) else { break };
            let mut luminance = [[0; 64]; 4];
            for block in &mut luminance {
                let Some(decoded) = decode_block(&mut input, &self.quant_y, &self.scale) else { break 'macroblocks };
                *block = decoded;
            }
            for y in 0..16 {
                for x in 0..16 {
                    let chroma = (y / 2) * 8 + x / 2;
                    let cr = cr[chroma];
                    let cb = cb[chroma];
                    let luma = luminance[(y / 8) * 2 + x / 8][(y % 8) * 8 + x % 8];
                    let rgb = [
                        luma + (1436 * cr + 512 >> 10),
                        luma - (352 * cb + 731 * cr + 512 >> 10),
                        luma + (1815 * cb + 512 >> 10),
                    ].map(|value| (value.clamp(-128, 127) + bias) as u8);
                    if depth == 2 {
                        self.output.extend(rgb);
                    } else {
                        let [r, g, b] = rgb.map(|value| (u16::from(value) + 4).min(255) >> 3);
                        self.output.extend((alpha | (b << 10) | (g << 5) | r).to_le_bytes());
                    }
                }
            }
        }
    }
}

fn decode_block(input: &mut impl Iterator<Item = u16>, quant: &[u8; 64], scale: &[i32; 64]) -> Option<[i32; 64]> {
    let first = input.find(|&halfword| halfword != 0xfe00)?;
    let coefficient = |value: u16| i32::from(((value << 6) as i16) >> 6);
    let q_scale = i32::from(first >> 10);
    let mut frequency = [0; 64];
    frequency[0] = (coefficient(first) * if q_scale == 0 { 2 } else { i32::from(quant[0]) })
        .clamp(-1024, 1023);
    let mut position = 0;
    loop {
        let next = input.next()?;
        position += usize::from(next >> 10) + 1;
        if position >= 64 {
            break;
        }
        let value = coefficient(next);
        let (index, quantized) = if q_scale == 0 {
            (position, value * 2)
        } else {
            (ZIGZAG[position], (value * i32::from(quant[position]) * q_scale + 4) >> 3)
        };
        frequency[index] = quantized.clamp(-1024, 1023);
    }
    Some(idct(frequency, scale))
}

fn idct(mut block: [i32; 64], scale: &[i32; 64]) -> [i32; 64] {
    let mut transformed = [0; 64];
    for _ in 0..2 {
        for y in 0..8 {
            for x in 0..8 {
                let sum: i32 = (0..8).map(|index| block[y + index * 8] * scale[x + index * 8]).sum();
                transformed[y * 8 + x] = (sum + 0x0fff) >> 13;
            }
        }
        std::mem::swap(&mut block, &mut transformed);
    }
    block.map(|value| (value << 23) >> 23)
}
