use emu_core::RGBA_BYTES_PER_PIXEL;

pub const SCREEN_WIDTH: usize = 160;
pub const SCREEN_HEIGHT: usize = 144;

const CYCLES_PER_SCANLINE: u32 = 456;
const TOTAL_SCANLINES: u8 = 154;
const VBLANK_START_LINE: u8 = 144;

const DMG_PALETTE: [[u8; 4]; 4] = [
    [0xE0, 0xF8, 0xD0, 0xFF], // Color 0: Lightest
    [0x88, 0xC0, 0x70, 0xFF], // Color 1: Light
    [0x34, 0x68, 0x56, 0xFF], // Color 2: Dark
    [0x08, 0x18, 0x20, 0xFF], // Color 3: Darkest
];

/// Interrupt requests produced while advancing the PPU.
#[derive(Debug, Clone, Copy, Default)]
pub struct PpuStepResult {
    pub vblank_irq: bool,
    pub stat_irq: bool,
}

/// Game Boy (DMG) Picture Processing Unit.
///
/// Maintains the `160x144` RGBA8888 framebuffer, advances scanline timing (`LY`),
/// updates `STAT` mode/coincidence bits, and renders Background, Window, and OAM sprites.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Ppu {
    #[serde(with = "crate::state::hex_bytes")]
    framebuffer: Vec<u8>,
    pub lcdc: u8,
    pub stat: u8,
    pub scy: u8,
    pub scx: u8,
    pub ly: u8,
    pub lyc: u8,
    pub bgp: u8,
    pub obp0: u8,
    pub obp1: u8,
    pub wy: u8,
    pub wx: u8,
    dot_counter: u32,
    window_line: u8,
    prev_stat_line: bool,
}

impl Default for Ppu {
    fn default() -> Self {
        Self::new()
    }
}

impl Ppu {
    pub(crate) fn valid_state(&self) -> bool {
        self.framebuffer.len() == SCREEN_WIDTH * SCREEN_HEIGHT * 4
            && self.ly < TOTAL_SCANLINES
            && self.dot_counter < CYCLES_PER_SCANLINE
            && self.window_line <= SCREEN_HEIGHT as u8
    }

    pub fn new() -> Self {
        let pixel_count = SCREEN_WIDTH * SCREEN_HEIGHT;
        let mut framebuffer = vec![0xFF; pixel_count * RGBA_BYTES_PER_PIXEL];
        for pixel in framebuffer.chunks_exact_mut(RGBA_BYTES_PER_PIXEL) {
            pixel.copy_from_slice(&DMG_PALETTE[0]);
        }

        Self {
            framebuffer,
            lcdc: 0x91,
            stat: 0x85,
            scy: 0x00,
            scx: 0x00,
            ly: 0x00,
            lyc: 0x00,
            bgp: 0xFC,
            obp0: 0xFF,
            obp1: 0xFF,
            wy: 0x00,
            wx: 0x00,
            dot_counter: 0,
            window_line: 0,
            prev_stat_line: false,
        }
    }

    pub fn framebuffer_rgba(&self) -> &[u8] {
        &self.framebuffer
    }

    /// Advances the PPU by `t_cycles`, rendering visible scanlines and reporting interrupts.
    pub fn step(&mut self, t_cycles: u32, vram: &[u8], oam: &[u8]) -> PpuStepResult {
        if self.lcdc & 0x80 == 0 {
            self.ly = 0;
            self.dot_counter = 0;
            self.window_line = 0;
            self.prev_stat_line = false;
            self.update_stat_bits(0);
            return PpuStepResult::default();
        }

        let mut result = PpuStepResult::default();
        self.dot_counter += t_cycles;

        while self.dot_counter >= CYCLES_PER_SCANLINE {
            self.dot_counter -= CYCLES_PER_SCANLINE;

            if self.ly < VBLANK_START_LINE {
                self.render_scanline(vram, oam);
            }

            self.ly = (self.ly + 1) % TOTAL_SCANLINES;
            if self.ly == VBLANK_START_LINE {
                result.vblank_irq = true;
                self.window_line = 0;
            } else if self.ly == 0 {
                self.window_line = 0;
            }

            let mode = if self.ly >= VBLANK_START_LINE { 1 } else { 2 };
            self.update_stat_bits(mode);
            if self.check_stat_irq_edge(mode) {
                result.stat_irq = true;
            }
        }

        let mode = if self.ly >= VBLANK_START_LINE {
            1 // V-Blank
        } else if self.dot_counter < 80 {
            2 // OAM Scan
        } else if self.dot_counter < 252 {
            3 // Drawing Pixels
        } else {
            0 // H-Blank
        };

        self.update_stat_bits(mode);
        if self.check_stat_irq_edge(mode) {
            result.stat_irq = true;
        }

        result
    }

    fn update_stat_bits(&mut self, mode: u8) {
        let coincidence = if self.ly == self.lyc { 0x04 } else { 0x00 };
        self.stat = (self.stat & 0xF8) | coincidence | (mode & 0x03);
    }

    fn check_stat_irq_edge(&mut self, mode: u8) -> bool {
        let lyc_match = (self.stat & 0x40 != 0) && (self.ly == self.lyc);
        let mode2 = (self.stat & 0x20 != 0) && mode == 2;
        let mode1 = (self.stat & 0x10 != 0) && mode == 1;
        let mode0 = (self.stat & 0x08 != 0) && mode == 0;
        let line = lyc_match || mode2 || mode1 || mode0;
        let rising = line && !self.prev_stat_line;
        self.prev_stat_line = line;
        rising
    }

    fn render_scanline(&mut self, vram: &[u8], oam: &[u8]) {
        let y = self.ly as usize;
        let row_offset = y * SCREEN_WIDTH * RGBA_BYTES_PER_PIXEL;
        let mut bg_color_indices = [0u8; SCREEN_WIDTH];

        let bg_enabled = self.lcdc & 0x01 != 0;
        let win_enabled = bg_enabled && (self.lcdc & 0x20 != 0) && self.ly >= self.wy && self.wx <= 166;
        let win_x_start = self.wx as i16 - 7;
        let mut drew_window = false;

        for x in 0..SCREEN_WIDTH {
            let color_id = if !bg_enabled {
                0
            } else if win_enabled && (x as i16) >= win_x_start {
                drew_window = true;
                let wx = (x as i16 - win_x_start) as u8;
                let wy = self.window_line;
                let map_base = if self.lcdc & 0x40 != 0 { 0x1C00 } else { 0x1800 };
                self.sample_tile_pixel(vram, map_base, wx, wy)
            } else {
                let bx = (x as u8).wrapping_add(self.scx);
                let by = self.ly.wrapping_add(self.scy);
                let map_base = if self.lcdc & 0x08 != 0 { 0x1C00 } else { 0x1800 };
                self.sample_tile_pixel(vram, map_base, bx, by)
            };

            bg_color_indices[x] = color_id;
            let shade = (self.bgp >> (color_id * 2)) & 0x03;
            let px_offset = row_offset + x * RGBA_BYTES_PER_PIXEL;
            self.framebuffer[px_offset..px_offset + 4].copy_from_slice(&DMG_PALETTE[shade as usize]);
        }

        if drew_window {
            self.window_line = self.window_line.wrapping_add(1);
        }

        if self.lcdc & 0x02 != 0 {
            self.render_sprites(vram, oam, row_offset, &bg_color_indices);
        }
    }

    fn sample_tile_pixel(&self, vram: &[u8], map_base: usize, x: u8, y: u8) -> u8 {
        let tile_col = (x / 8) as usize;
        let tile_row = (y / 8) as usize;
        let map_addr = map_base + tile_row * 32 + tile_col;
        let tile_id = vram.get(map_addr).copied().unwrap_or(0);

        let tile_addr = if self.lcdc & 0x10 != 0 {
            (tile_id as usize) * 16
        } else {
            let signed_id = tile_id as i8 as isize;
            (0x1000isize + signed_id * 16) as usize
        };

        let line = (y % 8) as usize;
        let lo = vram.get(tile_addr + line * 2).copied().unwrap_or(0);
        let hi = vram.get(tile_addr + line * 2 + 1).copied().unwrap_or(0);
        let bit = 7 - (x % 8);
        (((hi >> bit) & 1) << 1) | ((lo >> bit) & 1)
    }

    fn render_sprites(&mut self, vram: &[u8], oam: &[u8], row_offset: usize, bg_colors: &[u8; SCREEN_WIDTH]) {
        let sprite_height: i16 = if self.lcdc & 0x04 != 0 { 16 } else { 8 };
        let ly = self.ly as i16;

        // Collect up to 10 sprites intersecting the current scanline.
        let mut sprites: [(usize, i16, i16, u8, u8); 10] = [(0, 0, 0, 0, 0); 10];
        let mut count = 0;

        for idx in 0..40 {
            let base = idx * 4;
            let sy = oam[base] as i16 - 16;
            let sx = oam[base + 1] as i16 - 8;
            let tile = oam[base + 2];
            let attr = oam[base + 3];

            if ly >= sy && ly < sy + sprite_height {
                sprites[count] = (idx, sy, sx, tile, attr);
                count += 1;
                if count == 10 {
                    break;
                }
            }
        }

        // Track winning X coordinate per pixel (smaller X wins; ties broken by earlier OAM index).
        let mut best_x = [i16::MAX; SCREEN_WIDTH];

        for &( _, sy, sx, raw_tile, attr) in &sprites[..count] {
            let flip_y = attr & 0x40 != 0;
            let flip_x = attr & 0x20 != 0;
            let bg_priority = attr & 0x80 != 0;
            let palette = if attr & 0x10 != 0 { self.obp1 } else { self.obp0 };

            let mut row = ly - sy;
            if flip_y {
                row = sprite_height - 1 - row;
            }

            let tile = if sprite_height == 16 {
                raw_tile & 0xFE
            } else {
                raw_tile
            };
            let tile_addr = (tile as usize) * 16 + (row as usize) * 2;
            let lo = vram.get(tile_addr).copied().unwrap_or(0);
            let hi = vram.get(tile_addr + 1).copied().unwrap_or(0);

            for px_in_tile in 0..8i16 {
                let screen_x = sx + px_in_tile;
                if !(0..SCREEN_WIDTH as i16).contains(&screen_x) {
                    continue;
                }
                let x = screen_x as usize;
                if sx >= best_x[x] {
                    continue;
                }

                let bit = if flip_x { px_in_tile } else { 7 - px_in_tile };
                let color_id = (((hi >> bit) & 1) << 1) | ((lo >> bit) & 1);
                if color_id == 0 {
                    continue; // Color 0 is transparent for sprites
                }

                best_x[x] = sx;
                if bg_priority && bg_colors[x] != 0 {
                    continue;
                }

                let shade = (palette >> (color_id * 2)) & 0x03;
                let px_offset = row_offset + x * RGBA_BYTES_PER_PIXEL;
                self.framebuffer[px_offset..px_offset + 4].copy_from_slice(&DMG_PALETTE[shade as usize]);
            }
        }
    }
}
