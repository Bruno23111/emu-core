pub const REG_BASE: u32 = 0x0410_0000;

#[derive(Clone, Copy, Default)]
struct Image {
    address: usize,
    width: usize,
    size: u32,
}

impl Image {
    fn from_command(high: u32, low: u32) -> Self {
        Self {
            address: (low & 0x00ff_ffff) as usize,
            width: (high & 0xfff) as usize + 1,
            size: (high >> 19) & 3,
        }
    }
}

#[derive(Clone, Copy, Default)]
struct Tile {
    format: u32,
    size: u32,
    line: usize,
    address: usize,
    palette: usize,
    mode: [u32; 2],
    mask: [u32; 2],
    shift: [u32; 2],
    low: [usize; 2],
    high: [usize; 2],
}

#[derive(Clone, Copy)]
struct CombinerCycle {
    rgb: [usize; 4],
    alpha: [usize; 4],
    rgb_factor_is_alpha: bool,
}

impl CombinerCycle {
    fn decode(high: u32, low: u32, first: bool) -> Self {
        let (rgb, alpha) = if first {
            (
                [(high >> 20) & 15, (low >> 28) & 15, (high >> 15) & 31, (low >> 15) & 7],
                [(high >> 12) & 7, (low >> 12) & 7, (high >> 9) & 7, (low >> 9) & 7],
            )
        } else {
            (
                [(high >> 5) & 15, (low >> 24) & 15, high & 31, (low >> 6) & 7],
                [(low >> 21) & 7, (low >> 3) & 7, (low >> 18) & 7, low & 7],
            )
        };
        let rgb_factor_is_alpha = (7..=12).contains(&rgb[2]);
        let rgb_factor = match rgb[2] {
            0..=5 => rgb[2],
            7..=12 => rgb[2] - 7,
            _ => 7,
        };
        let alpha_factor = if (1..=5).contains(&alpha[2]) { alpha[2] } else { 7 };
        Self {
            rgb: Self::equation(rgb, rgb_factor),
            alpha: Self::equation(alpha, alpha_factor),
            rgb_factor_is_alpha,
        }
    }

    fn equation([a, b, _, d]: [u32; 4], factor: u32) -> [usize; 4] {
        let (a, b) = (a.min(7), b.min(7));
        if a == b || factor == 7 {
            [7, 7, 7, d as usize]
        } else {
            [a as usize, b as usize, factor as usize, d as usize]
        }
    }

    fn evaluate(self, colors: &[[u8; 4]; 8]) -> [u8; 4] {
        let [a, b, c, d] = self.rgb;
        let mut result = colors[d];
        let equation = |a: u8, b: u8, c: u8, d: u8| {
            ((i32::from(a) - i32::from(b)) * i32::from(c) / 255 + i32::from(d))
                .clamp(0, 255) as u8
        };
        if c != 7 {
            for (channel, value) in result[..3].iter_mut().enumerate() {
                let factor_channel = if self.rgb_factor_is_alpha { 3 } else { channel };
                *value = equation(colors[a][channel], colors[b][channel], colors[c][factor_channel], *value);
            }
        }
        let [a, b, c, d] = self.alpha;
        result[3] = if c == 7 {
            colors[d][3]
        } else {
            equation(colors[a][3], colors[b][3], colors[c][3], colors[d][3])
        };
        result
    }
}

pub struct Rdp {
    start: u32,
    end: u32,
    current: u32,
    status: u32,
    start_valid: bool,
    target: Image,
    texture: Image,
    depth: usize,
    tmem: [u8; 4096],
    tiles: [Tile; 8],
    scissor: [usize; 4],
    modes: [u32; 2],
    combiner: [CombinerCycle; 2],
    fill: u32,
    primitive: [u8; 4],
    environment: [u8; 4],
    blend: [u8; 4],
    fog: [u8; 4],
    pub interrupt: bool,
}

impl Default for Rdp {
    fn default() -> Self {
        Self {
            start: 0,
            end: 0,
            current: 0,
            status: 0,
            start_valid: false,
            target: Image::default(),
            texture: Image::default(),
            depth: 0,
            tmem: [0; 4096],
            tiles: [Tile::default(); 8],
            scissor: [0, 0, 1024, 1024],
            modes: [0; 2],
            combiner: [CombinerCycle::decode(0, 0, true), CombinerCycle::decode(0, 0, false)],
            fill: 0,
            primitive: [255; 4],
            environment: [0; 4],
            blend: [0; 4],
            fog: [0; 4],
            interrupt: false,
        }
    }
}

impl Rdp {
    pub fn read(&self, index: usize) -> u32 {
        match index {
            0 => self.start,
            1 => self.end,
            2 => self.current,
            3 => (1 << 7) | self.status | (u32::from(self.start_valid) << 10),
            _ => 0,
        }
    }

    pub fn write(&mut self, index: usize, word: u32, ram: &mut [u8], dmem: &[u8]) -> Result<(), String> {
        match index {
            0 if !self.start_valid => {
                self.start = word & 0x00ff_fff8;
                self.start_valid = true;
            }
            1 => {
                self.end = word & 0x00ff_fff8;
                if self.start_valid {
                    self.current = self.start;
                    self.start_valid = false;
                }
            }
            3 => {
                for bit in 0..3 {
                    match (word >> (bit * 2)) & 3 {
                        1 => self.status &= !(1 << bit),
                        2 => self.status |= 1 << bit,
                        _ => {}
                    }
                }
            }
            _ => {}
        }
        if self.status & 2 == 0 {
            self.process_commands(ram, dmem)?;
        }
        Ok(())
    }

    fn process_commands(&mut self, ram: &mut [u8], dmem: &[u8]) -> Result<(), String> {
        while self.current + 8 <= self.end {
            let (words, length, command) = {
                let xbus = self.status & 1 != 0;
                let source: &[u8] = if xbus { dmem } else { ram };
                let mut words = [0; 44];
                let read = |index: usize| {
                    let address = self.current as usize + index * 4;
                    let address = if xbus { address & 0xfff } else { address };
                    source.get(address..address + 4)
                        .map(|bytes| u32::from_be_bytes(bytes.try_into().unwrap()))
                        .ok_or_else(|| format!("comando RDP fora da memória: {address:#08x}"))
                };
                words[0] = read(0)?;
                let command = (words[0] >> 24) & 63;
                let length = match command {
                    8..=15 => 8 + usize::from(command & 4 != 0) * 16
                        + usize::from(command & 2 != 0) * 16 + usize::from(command & 1 != 0) * 4,
                    0x24 | 0x25 => 4,
                    _ => 2,
                };
                if self.current + (length * 4) as u32 > self.end {
                    break;
                }
                for (index, word) in words[..length].iter_mut().enumerate().skip(1) {
                    *word = read(index)?;
                }
                (words, length, command)
            };
            self.command(command, &words[..length], ram)?;
            self.current += (length * 4) as u32;
        }
        Ok(())
    }

    fn command(&mut self, command: u32, words: &[u32], ram: &mut [u8]) -> Result<(), String> {
        let [high, low] = [words[0], words[1]];
        let tile_id = ((low >> 24) & 7) as usize;
        let coord = |word: u32| [((word >> 12) & 0xfff) as usize, (word & 0xfff) as usize];
        match command {
            0 | 0x26..=0x28 => {}
            8..=15 => self.triangle(command, words, ram),
            0x24 | 0x25 => self.rectangle(words, command == 0x25, ram),
            0x29 => self.interrupt = true,
            0x2d => {
                let [x0, y0] = coord(high);
                let [x1, y1] = coord(low);
                self.scissor = [x0 >> 2, y0 >> 2, x1 >> 2, y1 >> 2];
            }
            0x2f => self.modes = [high & 0x00ff_ffff, low],
            0x30 | 0x33 | 0x34 => self.load_texture(command, self.tiles[tile_id], coord(high), coord(low), ram),
            0x32 => {
                self.tiles[tile_id].low = coord(high);
                self.tiles[tile_id].high = coord(low);
            }
            0x35 => {
                let tile = &mut self.tiles[tile_id];
                tile.format = (high >> 21) & 7;
                tile.size = (high >> 19) & 3;
                tile.line = ((high >> 9) & 0x1ff) as usize * 8;
                tile.address = (high & 0x1ff) as usize * 8;
                tile.palette = ((low >> 20) & 15) as usize;
                tile.mode = [(low >> 8) & 3, (low >> 18) & 3];
                tile.mask = [(low >> 4) & 15, (low >> 14) & 15];
                tile.shift = [low & 15, (low >> 10) & 15];
            }
            0x36 => self.rectangle(words, false, ram),
            0x37 => self.fill = low,
            0x38 => self.fog = low.to_be_bytes(),
            0x39 => self.blend = low.to_be_bytes(),
            0x3a => self.primitive = low.to_be_bytes(),
            0x3b => self.environment = low.to_be_bytes(),
            0x3c => {
                self.combiner = [CombinerCycle::decode(high, low, true), CombinerCycle::decode(high, low, false)];
            }
            0x3d => self.texture = Image::from_command(high, low),
            0x3e => self.depth = (low & 0x00ff_ffff) as usize,
            0x3f => self.target = Image::from_command(high, low),
            _ => return Err(format!("comando RDP não implementado: {command:#04x}")),
        }
        Ok(())
    }

    fn load_texture(&mut self, command: u32, tile: Tile, start: [usize; 2], end: [usize; 2], ram: &[u8]) {
        let bits = 4 << self.texture.size;
        let [u, v] = start.map(|value| value / 4);
        let first = self.texture.address + (v * self.texture.width + u) * bits / 8;
        match command {
            0x30 => {
                let count = (end[0] / 4).saturating_sub(u) + 1;
                for index in 0..count {
                    let source = first + index * 2;
                    let target = (tile.address + index * 8) & 0xfff;
                    if let Some(pair) = ram.get(source..source + 2) {
                        self.tmem[target..target + 2].copy_from_slice(pair);
                    }
                }
            }
            0x33 => {
                self.copy_texture(ram, first, tile.address, end[0] + 1);
            }
            _ => {
                let width = (end[0] / 4).saturating_sub(u) + 1;
                let height = (end[1] / 4).saturating_sub(v) + 1;
                for row in 0..height {
                    self.copy_texture(
                        ram, first + row * self.texture.width * bits / 8,
                        tile.address + row * tile.line, width,
                    );
                }
            }
        }
    }

    fn copy_texture(&mut self, ram: &[u8], source: usize, target: usize, texels: usize) {
        let bytes = ram.get(source..).unwrap_or_default();
        if self.texture.size == 3 {
            // RGBA32 stores RG and BA in separate halves of TMEM. Tile line
            // therefore advances by the row pitch of just one half.
            for (index, rgba) in bytes.chunks_exact(4).take(texels).enumerate() {
                let rg = (target + index * 2) & 0x7ff;
                let ba = rg | 0x800;
                self.tmem[rg..rg + 2].copy_from_slice(&rgba[..2]);
                self.tmem[ba..ba + 2].copy_from_slice(&rgba[2..]);
            }
            return;
        }
        let count = (texels * (4 << self.texture.size)).div_ceil(8);
        for (index, &byte) in bytes.iter().take(count).enumerate() {
            self.tmem[(target + index) & 0xfff] = byte;
        }
    }

    fn sample(&self, tile: &Tile, s: f64, t: f64) -> [u8; 4] {
        let mut position = [0; 2];
        for (axis, coordinate) in [s, t].into_iter().enumerate() {
            const SHIFT_SCALE: [f64; 16] = [
                1.0, 0.5, 0.25, 0.125, 1.0 / 16.0, 1.0 / 32.0, 1.0 / 64.0, 1.0 / 128.0,
                1.0 / 256.0, 1.0 / 512.0, 1.0 / 1024.0, 32.0, 16.0, 8.0, 4.0, 2.0,
            ];
            let coordinate = coordinate * SHIFT_SCALE[tile.shift[axis] as usize];
            let mut value = (coordinate.floor() as i32).saturating_sub((tile.low[axis] / 4) as i32);
            if tile.mode[axis] & 2 != 0 || tile.mask[axis] == 0 {
                value = value.clamp(0, (tile.high[axis].saturating_sub(tile.low[axis]) / 4) as i32);
            }
            if tile.mask[axis] != 0 {
                let limit = 1 << tile.mask[axis];
                if tile.mode[axis] & 1 != 0 && value & limit != 0 {
                    value = !value;
                }
                value &= limit - 1;
            }
            position[axis] = value as usize;
        }
        let [x, y] = position;
        if (tile.format, tile.size) == (0, 3) {
            let rg = (tile.address + y * tile.line + x * 2) & 0x7ff;
            let ba = rg | 0x800;
            return [self.tmem[rg], self.tmem[rg + 1], self.tmem[ba], self.tmem[ba + 1]];
        }
        let bits = 4 << tile.size;
        let at = tile.address + y * tile.line + x * bits / 8;
        let read = |offset: usize| self.tmem[(at + offset) & 0xfff];
        let byte = read(0);
        let nibble = if x & 1 == 0 { byte >> 4 } else { byte & 15 };
        match (tile.format, tile.size) {
            (0, 2) => rgba5551(u16::from_be_bytes([byte, read(1)])),
            (2, 0 | 1) => {
                let index = if tile.size == 0 { tile.palette * 16 + usize::from(nibble) } else { usize::from(byte) };
                let tlut = 0x800 + index * 8;
                let pair = [self.tmem[tlut], self.tmem[tlut + 1]];
                if self.modes[0] & (1 << 14) != 0 {
                    [pair[0], pair[0], pair[0], pair[1]]
                } else {
                    rgba5551(u16::from_be_bytes(pair))
                }
            }
            (3, 0) => {
                let intensity = (u16::from(nibble >> 1) * 255 / 7) as u8;
                [intensity, intensity, intensity, (nibble & 1) * 255]
            }
            (3, 1) => {
                let intensity = (byte >> 4) * 17;
                [intensity, intensity, intensity, (byte & 15) * 17]
            }
            (3, 2) => [byte, byte, byte, read(1)],
            (4, 0) => [nibble * 17; 4],
            (4, 1) => [byte; 4],
            _ => [0; 4],
        }
    }

    fn rectangle(&self, words: &[u32], flipped: bool, ram: &mut [u8]) {
        let x0 = ((words[1] >> 12) & 0xfff) as usize / 4;
        let y0 = (words[1] & 0xfff) as usize / 4;
        let x1 = ((words[0] >> 12) & 0xfff) as usize / 4;
        let y1 = (words[0] & 0xfff) as usize / 4;
        let cycle = (self.modes[0] >> 20) & 3;
        let inclusive = usize::from(cycle >= 2);
        let columns = x0.max(self.scissor[0])..(x1 + inclusive).min(self.scissor[2]).min(self.target.width);
        let rows = y0.max(self.scissor[1])..(y1 + inclusive).min(self.scissor[3]);
        if columns.is_empty() {
            return;
        }
        if words.len() == 2 {
            if cycle == 3 {
                for y in rows {
                    self.fill_span(y, columns.clone(), ram);
                }
            } else {
                let color = self.combine([[0; 4]; 2], [255; 4]);
                for y in rows {
                    for x in columns.clone() {
                        self.draw_pixel(x, y, color, None, ram);
                    }
                }
            }
            return;
        }

        let sampled = self.sampled_tiles();
        let tile = ((words[1] >> 24) & 7) as usize;
        let s0 = f64::from((words[2] >> 16) as i16) / 32.0;
        let t0 = f64::from(words[2] as i16) / 32.0;
        let dsdx = f64::from((words[3] >> 16) as i16) / 1024.0;
        let dtdy = f64::from(words[3] as i16) / 1024.0;
        for y in rows {
            for x in columns.clone() {
                let (dx, dy) = ((x - x0) as f64, (y - y0) as f64);
                let (ds, dt) = if flipped { (dy, dx) } else { (dx, dy) };
                let texels = self.sample_tiles(tile, sampled, s0 + ds * dsdx, t0 + dt * dtdy);
                self.draw_pixel(x, y, self.combine(texels, [255; 4]), None, ram);
            }
        }
    }

    fn triangle(&self, command: u32, words: &[u32], ram: &mut [u8]) {
        let y_low = signed14(words[0]);
        let y_mid = signed14(words[1] >> 16);
        let y_high = signed14(words[1]);
        let major_left = words[0] & (1 << 23) != 0;
        let tile = ((words[0] >> 16) & 7) as usize;
        let base_y = y_high >> 2;
        let y_start = ((y_high + 3) >> 2).max(self.scissor[1] as i32);
        let y_end = ((y_low + 3) >> 2).min(self.scissor[3] as i32);
        let mut start = 8;
        let mut block = |enabled| {
            if enabled {
                let block = &words[start..start + 16];
                start += 16;
                Some(block)
            } else {
                None
            }
        };
        let shade = block(command & 4 != 0).map(|words| {
            std::array::from_fn::<_, 4, _>(|channel| Gradient::decode(words, channel))
        });
        let sampled = self.sampled_tiles();
        let texture = block(command & 2 != 0).filter(|_| sampled.contains(&true)).map(|words| {
            std::array::from_fn::<_, 3, _>(|channel| Gradient::decode(words, channel))
        });
        let depth_test = self.modes[1] & 0x10 != 0;
        let depth = (command & 1 != 0).then(|| &words[start..]);
        for y in y_start..y_end {
            let dy = f64::from(y - base_y);
            let major = edge(words[4], words[5], dy);
            let minor = if y * 4 < y_mid {
                edge(words[6], words[7], dy)
            } else {
                edge(words[2], words[3], f64::from(y) - f64::from(y_mid) / 4.0)
            };
            let (left, right) = if major_left { (major, minor) } else { (minor, major) };
            let x0 = (left.ceil() as i32).max(self.scissor[0] as i32);
            let x1 = (right.ceil() as i32).min(self.scissor[2].min(self.target.width) as i32);
            for x in x0..x1 {
                let dx = f64::from(x) - major;
                let z = depth.map(|block| {
                    (f64::from(block[0] as i32) / 65536.0
                        + f64::from(block[1] as i32) / 65536.0 * dx
                        + f64::from(block[2] as i32) / 65536.0 * dy).clamp(0.0, 65532.0) as u16
                });
                // Rejected pixels need no texture or combiner work. Depth writes
                // still happen after the alpha test in draw_pixel.
                if let Some(z) = z.filter(|_| depth_test) {
                    let offset = self.depth + (y as usize * self.target.width + x as usize) * 2;
                    if let Some(bytes) = ram.get(offset..offset + 2) {
                        if z > u16::from_be_bytes([bytes[0], bytes[1]]) {
                            continue;
                        }
                    }
                }
                let shade = shade.as_ref().map_or([255; 4], |block| {
                    std::array::from_fn(|component| block[component].at(dx, dy).clamp(0.0, 255.0) as u8)
                });
                let texels = texture.as_ref().map_or([[255; 4]; 2], |block| {
                    let s = block[0].at(dx, dy);
                    let t = block[1].at(dx, dy);
                    let w = block[2].at(dx, dy);
                    let scale = if self.modes[0] & (1 << 19) != 0 && w != 0.0 { 1024.0 / w } else { 1.0 / 32.0 };
                    self.sample_tiles(tile, sampled, s * scale, t * scale)
                });
                let color = self.combine(texels, shade);
                self.draw_pixel(x as usize, y as usize, color, z, ram);
            }
        }
    }

    fn fill_span(&self, y: usize, columns: std::ops::Range<usize>, ram: &mut [u8]) {
        let first_pixel = y * self.target.width + columns.start;
        let count = columns.len();
        match self.target.size {
            2 => {
                let offset = self.target.address + first_pixel * 2;
                let end = (offset + count * 2).min(ram.len());
                if let Some(bytes) = ram.get_mut(offset..end) {
                    let fill = if first_pixel & 1 == 0 { self.fill } else { self.fill.rotate_left(16) };
                    let fill = fill.to_be_bytes();
                    let mut pairs = bytes.chunks_exact_mut(4);
                    for pair in &mut pairs {
                        pair.copy_from_slice(&fill);
                    }
                    if let Some(last_pixel) = pairs.into_remainder().get_mut(..2) {
                        last_pixel.copy_from_slice(&fill[..2]);
                    }
                }
            }
            3 => {
                let offset = self.target.address + first_pixel * 4;
                let end = (offset + count * 4).min(ram.len());
                if let Some(bytes) = ram.get_mut(offset..end) {
                    for pixel in bytes.chunks_exact_mut(4) {
                        pixel.copy_from_slice(&self.fill.to_be_bytes());
                    }
                }
            }
            _ => {}
        }
    }

    fn draw_pixel(&self, x: usize, y: usize, color: [u8; 4], z: Option<u16>, ram: &mut [u8]) {
        if color[3] == 0 || (self.modes[1] & 1 != 0 && color[3] < self.blend[3]) {
            return;
        }
        let index = y * self.target.width + x;
        if let Some(z) = z {
            let offset = self.depth + index * 2;
            if let Some(bytes) = ram.get_mut(offset..offset + 2) {
                let previous = u16::from_be_bytes([bytes[0], bytes[1]]);
                if self.modes[1] & 0x10 != 0 && z > previous {
                    return;
                }
                if self.modes[1] & 0x20 != 0 {
                    bytes.copy_from_slice(&z.to_be_bytes());
                }
            }
        }
        match self.target.size {
            2 => {
                let offset = self.target.address + index * 2;
                if let Some(bytes) = ram.get_mut(offset..offset + 2) {
                    let rgb = if color[3] == 255 {
                        color
                    } else {
                        blend_pixel(color, rgba5551(u16::from_be_bytes([bytes[0], bytes[1]])))
                    };
                    let packed = (u16::from(rgb[0] >> 3) << 11) | (u16::from(rgb[1] >> 3) << 6)
                        | (u16::from(rgb[2] >> 3) << 1) | 1;
                    bytes.copy_from_slice(&packed.to_be_bytes());
                }
            }
            3 => {
                let offset = self.target.address + index * 4;
                if let Some(bytes) = ram.get_mut(offset..offset + 4) {
                    let old = [bytes[0], bytes[1], bytes[2], bytes[3]];
                    bytes.copy_from_slice(&blend_pixel(color, old));
                }
            }
            _ => {}
        }
    }

    fn sampled_tiles(&self) -> [bool; 2] {
        let cycle_type = (self.modes[0] >> 20) & 3;
        if cycle_type == 2 {
            return [true, false];
        }
        let mut sampled = [false; 2];
        for cycle in &self.combiner[usize::from(cycle_type != 1)..] {
            for index in cycle.rgb.into_iter().chain(cycle.alpha) {
                if (1..=2).contains(&index) {
                    sampled[index - 1] = true;
                }
            }
        }
        sampled
    }

    fn sample_tiles(&self, tile: usize, sampled: [bool; 2], s: f64, t: f64) -> [[u8; 4]; 2] {
        std::array::from_fn(|index| {
            if sampled[index] {
                self.sample(&self.tiles[(tile + index) & 7], s, t)
            } else {
                [0; 4]
            }
        })
    }

    fn combine(&self, texels: [[u8; 4]; 2], shade: [u8; 4]) -> [u8; 4] {
        let mut colors = [[0; 4], texels[0], texels[1], self.primitive, shade, self.environment, [255; 4], [0; 4]];
        match (self.modes[0] >> 20) & 3 {
            1 => colors[0] = self.combiner[0].evaluate(&colors),
            2 => return texels[0],
            _ => {}
        }
        self.combiner[1].evaluate(&colors)
    }

}

fn signed14(word: u32) -> i32 {
    ((word << 18) as i32) >> 18
}

fn edge(position: u32, slope: u32, dy: f64) -> f64 {
    (f64::from(position as i32) + f64::from(slope as i32) * dy) / 65536.0
}

struct Gradient {
    start: f64,
    dx: f64,
    dy: f64,
}

impl Gradient {
    fn decode(block: &[u32], channel: usize) -> Self {
        let part = |index: usize| {
            let word = index + channel / 2;
            let shift = if channel & 1 == 0 { 16 } else { 0 };
            let high = (block[word] >> shift) as u16;
            let low = (block[word + 4] >> shift) as u16;
            f64::from(((u32::from(high) << 16) | u32::from(low)) as i32) / 65536.0
        };
        Self { start: part(0), dx: part(2), dy: part(8) }
    }

    fn at(&self, dx: f64, dy: f64) -> f64 {
        self.start + self.dx * dx + self.dy * dy
    }
}

fn rgba5551(color: u16) -> [u8; 4] {
    let expand = |shift: u32| {
        let value = ((color >> shift) & 31) as u8;
        (value << 3) | (value >> 2)
    };
    [expand(11), expand(6), expand(1), (color as u8 & 1) * 255]
}

fn blend_pixel(color: [u8; 4], old: [u8; 4]) -> [u8; 4] {
    let alpha = u16::from(color[3]);
    std::array::from_fn(|channel| {
        if channel == 3 { 255 } else {
            ((u16::from(color[channel]) * alpha + u16::from(old[channel]) * (255 - alpha)) / 255) as u8
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rgba32_texture_loads_preserve_each_row_and_all_channels() {
        let mut rdp = Rdp::default();
        let ram = std::array::from_fn::<_, 32, _>(|index| (index + 1) as u8);
        rdp.texture = Image { address: 0, width: 4, size: 3 };
        let tile = Tile {
            size: 3,
            line: 8,
            address: 16,
            high: [12, 4],
            ..Tile::default()
        };

        for (command, end) in [(0x34, [12, 4]), (0x33, [7, 0])] {
            rdp.tmem.fill(0);
            rdp.load_texture(command, tile, [0, 0], end, &ram);
            for (index, pixel) in ram.chunks_exact(4).enumerate() {
                assert_eq!(
                    rdp.sample(&tile, (index % 4) as f64, (index / 4) as f64),
                    pixel
                );
            }
        }
    }

    #[test]
    fn one_cycle_rectangle_uses_combiner_alpha_instead_of_fill_color() {
        let mut rdp = Rdp::default();
        let mut ram = [0x07, 0xc1];
        rdp.target = Image { address: 0, width: 1, size: 2 };
        rdp.combiner[1] = CombinerCycle::decode(0, (3 << 6) | 3, false); // RGB and alpha from primitive color.
        rdp.primitive = [255, 0, 0, 0];
        rdp.rectangle(&[0xf600_4004, 0], false, &mut ram);
        assert_eq!(ram, [0x07, 0xc1]);

        rdp.primitive[3] = 255;
        rdp.rectangle(&[0xf600_4004, 0], false, &mut ram);
        assert_eq!(ram, [0xf8, 0x01]);
    }

    #[test]
    fn rdp_dma_fills_an_rgba16_rectangle_and_signals_full_sync() {
        let mut ram = [0; 128];
        let commands: [u32; 10] = [
            0xff10_0003, 64,          // RGBA16 color image, four pixels wide
            0xef30_0000, 0,           // fill cycle
            0xf700_0000, 0xf801_07c1, // alternating red and green
            0xf600_c004, 0,           // inclusive rectangle (0, 0) to (3, 1)
            0xe900_0000, 0,           // full sync
        ];
        for (word, destination) in commands.into_iter().zip(ram.chunks_exact_mut(4)) {
            destination.copy_from_slice(&word.to_be_bytes());
        }

        let mut rdp = Rdp::default();
        rdp.write(0, 0, &mut ram, &[]).unwrap();
        rdp.write(1, 40, &mut ram, &[]).unwrap();
        assert_eq!(&ram[64..80], &[0xf8, 1, 7, 0xc1].repeat(4));
        assert_eq!(&ram[80..84], &[0; 4]);
        assert_eq!(rdp.read(2), 40);
        assert!(rdp.interrupt);
    }
}
