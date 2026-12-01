use emu_core::RGBA_BYTES_PER_PIXEL;

pub const SCREEN_WIDTH: usize = 256;
pub const SCREEN_HEIGHT: usize = 224;
pub const MASTER_CYCLES_PER_SCANLINE: u32 = 1364;
pub const TOTAL_SCANLINES: u16 = 262;
pub const VBLANK_START_SCANLINE: u16 = 225;

#[derive(Clone, Copy)]
struct LayerPixel {
    palette_index: u8,
    priority: u8,
    math_mask: u8,
}

impl LayerPixel {
    const BACKDROP: Self = Self {
        palette_index: 0,
        priority: 0,
        math_mask: 0x20,
    };
}

/// SNES Picture Processing Unit (S-PPU).
///
/// Maintains the `256x224` RGBA8888 framebuffer, 64 KiB VRAM, 512-byte CGRAM (BGR555),
/// 544-byte OAM, scanline timing, BG1/BG2/BG3 (Mode 0/1), and OBJ sprite rendering.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Ppu {
    #[serde(with = "crate::state::hex_bytes")]
    framebuffer: Vec<u8>,
    #[serde(with = "crate::state::hex_bytes")]
    vram: Vec<u8>,     // 64 KiB (32K words)
    #[serde(with = "crate::state::hex_bytes")]
    cgram: [u8; 512],  // 256 BGR555 colors
    #[serde(with = "crate::state::hex_bytes")]
    oam: [u8; 544],    // 128 sprites * 4 bytes + 32 bytes high table
    pub scanline: u16,
    master_cycles: u32,
    pub in_vblank: bool,
    // Registers
    pub inidisp: u8,   // 0x2100
    pub obsel: u8,     // 0x2101
    oam_addr: u16,     // 0x2102-0x2103 (byte address)
    oam_latch: u8,
    pub bgmode: u8,    // 0x2105
    pub bg1sc: u8,     // 0x2107
    pub bg2sc: u8,     // 0x2108
    pub bg3sc: u8,     // 0x2109
    pub bg12nba: u8,   // 0x210B
    pub bg34nba: u8,   // 0x210C
    pub bg1hofs: u16,  // 0x210D
    pub bg1vofs: u16,  // 0x210E
    pub bg2hofs: u16,  // 0x210F
    pub bg2vofs: u16,  // 0x2110
    pub bg3hofs: u16,  // 0x2111
    pub bg3vofs: u16,  // 0x2112
    bgofs_latch: u8,
    pub vmain: u8,     // 0x2115
    pub vmadd: u16,    // 0x2116-0x2117
    vram_prefetch: u16,
    pub cgadd: u8,     // 0x2121
    cgadd_high: bool,
    cg_latch: u8,
    pub tm: u8,        // 0x212C
    ts: u8,            // 0x212D
    cgwsel: u8,        // 0x2130
    cgadsub: u8,       // 0x2131
    fixed_color: u16,  // 0x2132
}

impl Default for Ppu {
    fn default() -> Self {
        Self::new()
    }
}

impl Ppu {
    pub(crate) fn valid_state(&self) -> bool {
        self.framebuffer.len() == SCREEN_WIDTH * SCREEN_HEIGHT * RGBA_BYTES_PER_PIXEL
            && self.vram.len() == 0x10000
            && self.scanline < TOTAL_SCANLINES
            && self.master_cycles < MASTER_CYCLES_PER_SCANLINE
            && self.oam_addr < 1024
            && self.fixed_color <= 0x7FFF
    }

    pub fn new() -> Self {
        Self {
            framebuffer: vec![0x00; SCREEN_WIDTH * SCREEN_HEIGHT * RGBA_BYTES_PER_PIXEL],
            vram: vec![0x00; 0x10000],
            cgram: [0x00; 512],
            oam: [0x00; 544],
            scanline: 0,
            master_cycles: 0,
            in_vblank: false,
            inidisp: 0x80,
            obsel: 0,
            oam_addr: 0,
            oam_latch: 0,
            bgmode: 0,
            bg1sc: 0,
            bg2sc: 0,
            bg3sc: 0,
            bg12nba: 0,
            bg34nba: 0,
            bg1hofs: 0,
            bg1vofs: 0,
            bg2hofs: 0,
            bg2vofs: 0,
            bg3hofs: 0,
            bg3vofs: 0,
            bgofs_latch: 0,
            vmain: 0,
            vmadd: 0,
            vram_prefetch: 0,
            cgadd: 0,
            cgadd_high: false,
            cg_latch: 0,
            tm: 0,
            ts: 0,
            cgwsel: 0,
            cgadsub: 0,
            fixed_color: 0,
        }
    }

    pub fn framebuffer_rgba(&self) -> &[u8] {
        &self.framebuffer
    }

    /// Advances PPU by `cycles` master cycles. Returns `true` when V-Blank begins.
    pub fn step(&mut self, cycles: u32) -> bool {
        let mut entered_vblank = false;
        self.master_cycles += cycles;

        while self.master_cycles >= MASTER_CYCLES_PER_SCANLINE {
            self.master_cycles -= MASTER_CYCLES_PER_SCANLINE;

            if (1..=SCREEN_HEIGHT as u16).contains(&self.scanline) {
                self.render_scanline((self.scanline - 1) as usize);
            }

            self.scanline = (self.scanline + 1) % TOTAL_SCANLINES;
            if self.scanline == VBLANK_START_SCANLINE {
                self.in_vblank = true;
                entered_vblank = true;
            } else if self.scanline == 0 {
                self.in_vblank = false;
            }
        }

        entered_vblank
    }

    pub fn read_register(&mut self, addr: u16) -> u8 {
        match addr {
            0x2138 => {
                let val = self.oam.get(self.oam_addr as usize).copied().unwrap_or(0);
                self.oam_addr = (self.oam_addr + 1) % 544;
                val
            }
            0x2139 => {
                let lo = self.vram_prefetch as u8;
                if (self.vmain & 0x80) == 0 {
                    self.vram_prefetch = self.read_vram_word(self.vmadd);
                    self.increment_vmadd();
                }
                lo
            }
            0x213A => {
                let hi = (self.vram_prefetch >> 8) as u8;
                if (self.vmain & 0x80) != 0 {
                    self.vram_prefetch = self.read_vram_word(self.vmadd);
                    self.increment_vmadd();
                }
                hi
            }
            0x213B => {
                let idx = (self.cgadd as usize) * 2 + usize::from(self.cgadd_high);
                let val = self.cgram[idx % 512];
                if self.cgadd_high {
                    self.cgadd = self.cgadd.wrapping_add(1);
                }
                self.cgadd_high = !self.cgadd_high;
                val
            }
            0x213F => 0x01,
            _ => 0x00,
        }
    }

    pub fn write_register(&mut self, addr: u16, val: u8) {
        match addr {
            0x2100 => self.inidisp = val,
            0x2101 => self.obsel = val,
            0x2102 => self.oam_addr = (self.oam_addr & 0x0200) | ((val as u16) << 1),
            0x2103 => {
                self.oam_addr = (self.oam_addr & 0x01FE) | (((val as u16) & 0x01) << 9);
            }
            0x2104 => {
                let idx = self.oam_addr as usize;
                if idx < 512 {
                    if (idx & 1) == 0 {
                        self.oam_latch = val;
                    } else {
                        self.oam[idx - 1] = self.oam_latch;
                        self.oam[idx] = val;
                    }
                } else if idx < 544 {
                    self.oam[idx] = val;
                }
                self.oam_addr = (self.oam_addr + 1) % 544;
            }
            0x2105 => self.bgmode = val,
            0x2107 => self.bg1sc = val,
            0x2108 => self.bg2sc = val,
            0x2109 => self.bg3sc = val,
            0x210B => self.bg12nba = val,
            0x210C => self.bg34nba = val,
            0x210D => {
                self.bg1hofs = ((val as u16) << 8) | (self.bgofs_latch as u16);
                self.bgofs_latch = val;
            }
            0x210E => {
                self.bg1vofs = ((val as u16) << 8) | (self.bgofs_latch as u16);
                self.bgofs_latch = val;
            }
            0x210F => {
                self.bg2hofs = ((val as u16) << 8) | (self.bgofs_latch as u16);
                self.bgofs_latch = val;
            }
            0x2110 => {
                self.bg2vofs = ((val as u16) << 8) | (self.bgofs_latch as u16);
                self.bgofs_latch = val;
            }
            0x2111 => {
                self.bg3hofs = ((val as u16) << 8) | (self.bgofs_latch as u16);
                self.bgofs_latch = val;
            }
            0x2112 => {
                self.bg3vofs = ((val as u16) << 8) | (self.bgofs_latch as u16);
                self.bgofs_latch = val;
            }
            0x2115 => self.vmain = val,
            0x2116 => {
                self.vmadd = (self.vmadd & 0xFF00) | (val as u16);
                self.vram_prefetch = self.read_vram_word(self.vmadd);
            }
            0x2117 => {
                self.vmadd = (self.vmadd & 0x00FF) | ((val as u16) << 8);
                self.vram_prefetch = self.read_vram_word(self.vmadd);
            }
            0x2118 => {
                let byte_addr = ((self.vmadd as usize) * 2) & 0xFFFF;
                self.vram[byte_addr] = val;
                if (self.vmain & 0x80) == 0 {
                    self.increment_vmadd();
                }
            }
            0x2119 => {
                let byte_addr = (((self.vmadd as usize) * 2) + 1) & 0xFFFF;
                self.vram[byte_addr] = val;
                if (self.vmain & 0x80) != 0 {
                    self.increment_vmadd();
                }
            }
            0x2121 => {
                self.cgadd = val;
                self.cgadd_high = false;
            }
            0x2122 => {
                if !self.cgadd_high {
                    self.cg_latch = val;
                    self.cgadd_high = true;
                } else {
                    let idx = (self.cgadd as usize) * 2;
                    self.cgram[idx] = self.cg_latch;
                    self.cgram[idx + 1] = val & 0x7F;
                    self.cgadd = self.cgadd.wrapping_add(1);
                    self.cgadd_high = false;
                }
            }
            0x212C => self.tm = val,
            0x212D => self.ts = val,
            0x2130 => self.cgwsel = val,
            0x2131 => self.cgadsub = val,
            0x2132 => {
                for (channel, shift) in [(0x20, 0), (0x40, 5), (0x80, 10)] {
                    if val & channel != 0 {
                        self.fixed_color = (self.fixed_color & !(31 << shift))
                            | (u16::from(val & 31) << shift);
                    }
                }
            }
            _ => {}
        }
    }

    fn read_vram_word(&self, word_addr: u16) -> u16 {
        let base = ((word_addr as usize) * 2) & 0xFFFE;
        u16::from_le_bytes([self.vram[base], self.vram[base + 1]])
    }

    fn increment_vmadd(&mut self) {
        let inc = match self.vmain & 0x03 {
            0 => 1,
            1 => 32,
            _ => 128,
        };
        self.vmadd = self.vmadd.wrapping_add(inc);
    }

    fn render_scanline(&mut self, y: usize) {
        let row_offset = y * SCREEN_WIDTH * RGBA_BYTES_PER_PIXEL;

        if (self.inidisp & 0x80) != 0 {
            for px in self.framebuffer[row_offset..row_offset + SCREEN_WIDTH * 4].chunks_exact_mut(4)
            {
                px.copy_from_slice(&[0, 0, 0, 255]);
            }
            return;
        }

        let brightness = (self.inidisp & 0x0F) as u16;
        let main = self.render_layers(y, self.tm);
        let use_subscreen = self.cgwsel & 2 != 0;
        let main_visible = !matches!(self.cgwsel >> 6, 1 | 3);
        let math_enabled = self.cgadsub & 0x3F != 0 && !matches!(self.cgwsel >> 4 & 3, 1 | 3);
        let sub = if math_enabled && use_subscreen {
            self.render_layers(y, self.ts)
        } else {
            [LayerPixel::BACKDROP; SCREEN_WIDTH]
        };

        for (x, (main, sub)) in main.into_iter().zip(sub).enumerate() {
            let mut color = if main_visible { self.cgram_color(main.palette_index) } else { 0 };
            if math_enabled && self.cgadsub & main.math_mask != 0 {
                let has_sub_pixel = use_subscreen && sub.priority != 0;
                let second = if has_sub_pixel {
                    self.cgram_color(sub.palette_index)
                } else {
                    self.fixed_color
                };
                let halve = self.cgadsub & 0x40 != 0 && main_visible
                    && (!use_subscreen || has_sub_pixel);
                color = Self::blend_colors(color, second, self.cgadsub & 0x80 != 0, halve);
            }
            let dst = row_offset + x * RGBA_BYTES_PER_PIXEL;
            self.framebuffer[dst..dst + 4].copy_from_slice(&Self::color_rgba(color, brightness));
        }
    }

    fn render_layers(&self, y: usize, enabled: u8) -> [LayerPixel; SCREEN_WIDTH] {
        let mut pixels = [LayerPixel::BACKDROP; SCREEN_WIDTH];
        let mode = self.bgmode & 0x07;
        let (bg_priority, obj_priority) = match mode {
            0 => ([[8, 11], [7, 10], [2, 5]], [3, 6, 9, 12]),
            1 if self.bgmode & 8 != 0 => ([[5, 8], [4, 7], [1, 10]], [2, 3, 6, 9]),
            _ => ([[6, 9], [5, 8], [1, 3]], [2, 4, 7, 10]),
        };
        if mode <= 1 {
            let backgrounds = [
                (self.bg1sc, self.bg12nba & 0x0F, self.bg1hofs, self.bg1vofs),
                (self.bg2sc, self.bg12nba >> 4, self.bg2hofs, self.bg2vofs),
                (self.bg3sc, self.bg34nba & 0x0F, self.bg3hofs, self.bg3vofs),
            ];
            for (layer, (map, tiles, hofs, vofs)) in backgrounds.into_iter().enumerate() {
                let mask = 1 << layer;
                if enabled & mask != 0 {
                    let bpp = if mode == 0 || layer == 2 { 2 } else { 4 };
                    let palette_base = if mode == 0 { layer * 32 } else { 0 };
                    self.render_bg_layer(
                        y, &mut pixels, map, usize::from(tiles) << 12, hofs, vofs,
                        bpp, palette_base, mask, bg_priority[layer],
                    );
                }
            }
        }

        if enabled & 0x10 != 0 {
            let mut sprites = [LayerPixel::BACKDROP; SCREEN_WIDTH];
            self.render_sprites_scanline(y, &mut sprites, obj_priority);
            for (pixel, sprite) in pixels.iter_mut().zip(sprites) {
                if sprite.priority > pixel.priority {
                    *pixel = sprite;
                }
            }
        }
        pixels
    }

    #[allow(clippy::too_many_arguments)]
    fn render_bg_layer(
        &self,
        y: usize,
        pixels: &mut [LayerPixel; SCREEN_WIDTH],
        map_config: u8,
        tile_base_word: usize,
        hofs: u16,
        vofs: u16,
        bpp: usize,
        palette_base: usize,
        math_mask: u8,
        priorities: [u8; 2],
    ) {
        let wide = map_config & 1 != 0;
        let tall = map_config & 2 != 0;
        let map_base = usize::from(map_config & 0xFC) << 8;
        let bg_y = (y as u16).wrapping_add(vofs) as usize;
        let tile_row = bg_y / 8;
        let fine_y = bg_y & 7;
        // Each screen occupies 0x400 words, with screens arranged in row-major order.
        let lower_screen = if tall && tile_row & 32 != 0 {
            if wide { 0x800 } else { 0x400 }
        } else {
            0
        };
        let row_base = map_base + lower_screen + (tile_row & 31) * 32;

        for (x, pixel) in pixels.iter_mut().enumerate() {
            let bg_x = (x as u16).wrapping_add(hofs) as usize;
            let tile_col = bg_x / 8;
            let fine_x = bg_x & 7;
            let right_screen = if wide && tile_col & 32 != 0 { 0x400 } else { 0 };

            let map_word = row_base + right_screen + (tile_col & 31);
            let entry = self.read_vram_word(map_word as u16);
            let priority = priorities[usize::from(entry & 0x2000 != 0)];
            if priority <= pixel.priority {
                continue;
            }
            let tile_id = (entry & 0x03FF) as usize;
            let palette_idx = ((entry >> 10) & 0x07) as usize;
            let flip_x = (entry & 0x4000) != 0;
            let flip_y = (entry & 0x8000) != 0;

            let py = if flip_y { 7 - fine_y } else { fine_y };
            let px_bit = if flip_x { fine_x } else { 7 - fine_x };

            let color_idx = self.sample_tile_pixel(tile_base_word, tile_id, bpp, py, px_bit);
            if color_idx == 0 {
                continue;
            }

            let palette_index = (palette_base + (palette_idx << bpp) + color_idx) as u8;
            *pixel = LayerPixel { palette_index, priority, math_mask };
        }
    }

    fn render_sprites_scanline(&self, y: usize, pixels: &mut [LayerPixel; SCREEN_WIDTH], priorities: [u8; 4]) {
        let base_word = ((self.obsel & 0x07) as usize) << 13;
        let name_gap = (((self.obsel >> 3) & 0x03) as usize) << 12;
        let (small_sz, large_sz) = match (self.obsel >> 5) & 0x07 {
            0 => (8, 16),
            1 => (8, 32),
            2 => (8, 64),
            3 => (16, 32),
            4 => (16, 64),
            _ => (32, 64),
        };

        // Iterate in reverse OAM order so lower OAM index draws on top.
        for idx in (0..128).rev() {
            let base = idx * 4;
            let x_lo = self.oam[base] as i16;
            let sy = self.oam[base + 1] as i16;
            let tile = self.oam[base + 2] as usize;
            let attr = self.oam[base + 3];

            let high = self.oam[512 + (idx >> 2)];
            let shift = (idx & 3) * 2;
            let x_msb = ((high >> shift) & 1) as i16;
            let is_large = ((high >> (shift + 1)) & 1) != 0;
            let mut sx = x_lo | (x_msb << 8);
            if sx >= 256 {
                sx -= 512;
            }

            let size = if is_large { large_sz } else { small_sz };
            let dy = (y as i16).wrapping_sub(sy) & 0xFF;
            if dy < 0 || dy >= size {
                continue;
            }

            let flip_x = (attr & 0x40) != 0;
            let flip_y = (attr & 0x80) != 0;
            let palette = ((attr >> 1) & 0x07) as usize;
            let priority = priorities[usize::from((attr >> 4) & 3)];
            let math_mask = if palette >= 4 { 0x10 } else { 0 };
            let name_table = (attr & 0x01) as usize;

            let py = if flip_y { size - 1 - dy } else { dy } as usize;
            let tile_y = py / 8;
            let fine_y = py & 7;
            let tile_base = base_word + if name_table != 0 { 0x1000 + name_gap } else { 0 };

            for px_off in 0..size {
                let screen_x = sx + px_off;
                if !(0..SCREEN_WIDTH as i16).contains(&screen_x) {
                    continue;
                }
                let px = if flip_x { size - 1 - px_off } else { px_off } as usize;
                let tile_x = px / 8;
                let fine_x = 7 - (px & 7);
                let sub_tile = (tile + tile_y * 16 + tile_x) & 0xFF;

                let color_idx = self.sample_tile_pixel(tile_base, sub_tile, 4, fine_y, fine_x);
                if color_idx == 0 {
                    continue;
                }

                let palette_index = (128 + palette * 16 + color_idx) as u8;
                pixels[screen_x as usize] = LayerPixel { palette_index, priority, math_mask };
            }
        }
    }

    fn sample_tile_pixel(
        &self,
        tile_base_word: usize,
        tile_id: usize,
        bpp: usize,
        row: usize,
        bit: usize,
    ) -> usize {
        let words_per_tile = bpp * 4;
        let word_addr = (tile_base_word + tile_id * words_per_tile + row) & 0x7FFF;
        let p01 = self.read_vram_word(word_addr as u16);
        let b0 = ((p01 as usize) >> bit) & 1;
        let b1 = ((p01 as usize) >> (bit + 8)) & 1;
        let mut color = b0 | (b1 << 1);

        if bpp == 4 {
            let p23 = self.read_vram_word(((word_addr + 8) & 0x7FFF) as u16);
            let b2 = ((p23 as usize) >> bit) & 1;
            let b3 = ((p23 as usize) >> (bit + 8)) & 1;
            color |= (b2 << 2) | (b3 << 3);
        }

        color
    }

    fn cgram_color(&self, index: u8) -> u16 {
        let base = usize::from(index) * 2;
        u16::from_le_bytes([self.cgram[base], self.cgram[base + 1]])
    }

    fn blend_colors(first: u16, second: u16, subtract: bool, halve: bool) -> u16 {
        let mut color = 0;
        for shift in [0, 5, 10] {
            let first = (first >> shift) & 31;
            let second = (second >> shift) & 31;
            let channel = if subtract { first.saturating_sub(second) } else { first + second };
            color |= (channel >> u32::from(halve)).min(31) << shift;
        }
        color
    }

    fn color_rgba(bgr555: u16, brightness: u16) -> [u8; 4] {
        let r5 = bgr555 & 0x1F;
        let g5 = (bgr555 >> 5) & 0x1F;
        let b5 = (bgr555 >> 10) & 0x1F;

        let scale = |c5: u16| -> u8 {
            let c8 = (c5 << 3) | (c5 >> 2);
            ((c8 * (brightness + 1)) / 16).min(255) as u8
        };

        [scale(r5), scale(g5), scale(b5), 0xFF]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_all_tilemap_quadrants() {
        let mut ppu = Ppu::new();
        ppu.inidisp = 15;
        ppu.tm = 1;
        ppu.bg1sc = 0x23;
        ppu.vram[16] = 0x80; // Tile 1, first pixel uses color 1.

        let colors = [0x001Fu16, 0x03E0, 0x7C00, 0x7FFF];
        for (quadrant, color) in colors.into_iter().enumerate() {
            let entry = 1 | ((quadrant as u16) << 10);
            let address = (0x2000 + quadrant * 0x400) * 2;
            ppu.vram[address..address + 2].copy_from_slice(&entry.to_le_bytes());
            let palette_address = (quadrant * 4 + 1) * 2;
            ppu.cgram[palette_address..palette_address + 2].copy_from_slice(&color.to_le_bytes());
        }

        for (quadrant, expected) in [
            [255, 0, 0, 255], [0, 255, 0, 255], [0, 0, 255, 255], [255, 255, 255, 255],
        ].into_iter().enumerate() {
            ppu.bg1hofs = (quadrant as u16 & 1) * 256;
            ppu.bg1vofs = (quadrant as u16 >> 1) * 256;
            ppu.render_scanline(0);
            assert_eq!(&ppu.framebuffer_rgba()[..4], &expected);
        }
    }

    #[test]
    fn blends_subscreen_background_with_main_backdrop() {
        let mut ppu = Ppu::new();
        ppu.write_register(0x2100, 15);
        ppu.write_register(0x2105, 1);
        ppu.write_register(0x2108, 0x20);
        ppu.write_register(0x212D, 2);
        ppu.write_register(0x2130, 2);
        ppu.write_register(0x2131, 0x20);
        ppu.vram[0x4000] = 1; // BG2 map entry uses tile 1.
        ppu.vram[32] = 0x80; // First pixel uses palette color 1.
        ppu.cgram[2] = 31;

        ppu.render_scanline(0);

        assert_eq!(&ppu.framebuffer_rgba()[..8], &[255, 0, 0, 255, 0, 0, 0, 255]);
    }
}
