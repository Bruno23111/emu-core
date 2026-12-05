use crate::Error;

const WIDTH: usize = 1024;
const HEIGHT: usize = 512;

pub(crate) struct Gpu {
    vram: Vec<u16>,
    packet: Vec<u32>,
    upload: Option<VramTransfer>,
    download: Option<VramTransfer>,
    display: (usize, usize),
    disabled: bool,
    mode: u32,
    draw_origin: (i32, i32),
    draw_min: (i32, i32),
    draw_max: (i32, i32),
    dma_direction: u32,
    read_latch: u32,
    draw_mode: u32,
    texture_window: u32,
    mask: u16,
}

#[derive(Clone, Copy, Default)]
struct Vertex {
    position: (i32, i32),
    color: u32,
    uv: (u8, u8),
}

#[derive(Clone, Copy)]
struct Texture {
    mode: u32,
    palette: u32,
    raw: bool,
}

struct VramTransfer {
    origin: (usize, usize),
    width: usize,
    pixels: usize,
    transferred: usize,
}

impl VramTransfer {
    fn new(x: usize, y: usize, w: usize, h: usize) -> Self {
        let width = (w.wrapping_sub(1) & (WIDTH - 1)) + 1;
        let height = (h.wrapping_sub(1) & (HEIGHT - 1)) + 1;
        Self { origin: (x, y), width, pixels: width * height, transferred: 0 }
    }

    fn next_pixel(&mut self) -> Option<usize> {
        if self.transferred == self.pixels {
            return None;
        }
        let x = self.origin.0 + self.transferred % self.width;
        let y = self.origin.1 + self.transferred / self.width;
        self.transferred += 1;
        Some((y % HEIGHT) * WIDTH + x % WIDTH)
    }

    fn finished(&self) -> bool {
        self.transferred == self.pixels
    }
}

impl Gpu {
    pub fn new() -> Self {
        Self {
            vram: vec![0; WIDTH * HEIGHT],
            packet: Vec::with_capacity(5),
            upload: None,
            download: None,
            display: (0, 0),
            disabled: true,
            mode: 0,
            draw_origin: (0, 0),
            draw_min: (0, 0),
            draw_max: (0, 0),
            dma_direction: 0,
            read_latch: 0,
            draw_mode: 0,
            texture_window: 0,
            mask: 0,
        }
    }

    pub fn timing(&self) -> (bool, u8) {
        let divider = if self.mode & 0x40 != 0 { 7 } else { [10, 8, 5, 4][(self.mode & 3) as usize] };
        (self.mode & 8 != 0, divider)
    }

    pub fn status(&self, timers: &crate::timers::Timers) -> u32 {
        let (field, odd_line) = timers.video_phase(
            self.mode & 8 != 0,
            self.mode & 0x20 != 0,
            self.mode & 4 != 0,
        );
        let read_ready = self.download.is_some();
        let dma_ready = match self.dma_direction {
            1 | 2 => true,
            3 => read_ready,
            _ => false,
        };
        (1 << 26) | (u32::from(read_ready) << 27) | (1 << 28)
            | (self.draw_mode & 0x7ff)
            | (u32::from(self.mask) << 11)
            | (u32::from(field) << 13)
            | (u32::from(odd_line) << 31)
            | (self.dma_direction << 29)
            | (u32::from(dma_ready) << 25)
            | (u32::from(self.disabled) << 23)
            | ((self.mode & 0x3f) << 17)
            | ((self.mode & 0x40) << 10)
    }

    pub fn read_data(&mut self) -> u32 {
        let Some(download) = &mut self.download else {
            return self.read_latch;
        };
        let mut word = 0;
        for shift in [0, 16] {
            if let Some(index) = download.next_pixel() {
                word |= u32::from(self.vram[index]) << shift;
            }
        }
        if download.finished() {
            self.download = None;
        }
        word
    }

    pub fn control(&mut self, word: u32) -> Result<(), Error> {
        match word >> 24 {
            0x00 => {
                let vram = std::mem::take(&mut self.vram);
                *self = Self::new();
                self.vram = vram;
            }
            0x01 => {
                self.packet.clear();
                self.upload = None;
                self.download = None;
            }
            0x02 => {} // No GPU interrupt is pending in this implementation.
            0x03 => self.disabled = word & 1 != 0,
            0x04 => self.dma_direction = word & 3,
            0x05 => self.display = ((word as usize & 0x3ff) & !1, (word as usize >> 10) & 0x1ff),
            0x06 | 0x07 => {} // Timing registers do not affect the static preview.
            0x08 => self.mode = word & 0x7f,
            0x10..=0x1f => {
                let position = |(x, y): (i32, i32)| (x as u32 & 0x3ff) | ((y as u32 & 0x1ff) << 10);
                self.read_latch = match word & 15 {
                    2 => self.texture_window,
                    3 => position(self.draw_min),
                    4 => position(self.draw_max),
                    5 => (self.draw_origin.0 as u32 & 0x7ff) | ((self.draw_origin.1 as u32 & 0x7ff) << 11),
                    7 => 2, // GPU version.
                    8 => 0,
                    _ => self.read_latch,
                };
            }
            _ => return Err(Error::UnsupportedGpuCommand { port: "GP1", word }),
        }
        Ok(())
    }

    pub fn command(&mut self, word: u32) -> Result<(), Error> {
        if let Some(upload) = &mut self.upload {
            for pixel in [word as u16, (word >> 16) as u16] {
                let Some(index) = upload.next_pixel() else { break };
                write_pixel(&mut self.vram[index], pixel, self.mask);
            }
            if upload.finished() {
                self.upload = None;
            }
            return Ok(());
        }

        let command = self.packet.first().copied().unwrap_or(word) >> 24;
        match command {
            0x00 | 0x01 => return Ok(()),
            0xe1 => self.draw_mode = word & 0x3fff,
            0xe2 => self.texture_window = word & 0x000f_ffff,
            0xe6 => self.mask = word as u16 & 3,
            0xe3 => self.draw_min = drawing_coordinate(word),
            0xe4 => self.draw_max = drawing_coordinate(word),
            0xe5 => {
                self.draw_origin = (signed_11(word), signed_11(word >> 11));
            }
            0x40 | 0x48 => {
                if self.packet.len() < 2 {
                    self.packet.push(word);
                    return Ok(());
                }
                if command == 0x48 && self.packet.len() == 3
                    && word & 0xf000_f000 == 0x5000_5000
                {
                    self.packet.clear();
                    return Ok(());
                }

                let start = self.vertex(*self.packet.last().unwrap());
                let end = self.vertex(word);
                let color = rgb15(self.packet[0]);
                self.line(start, end, color);
                match (command, self.packet.len()) {
                    (0x40, _) => self.packet.clear(),
                    (_, 2) => self.packet.push(word),
                    _ => self.packet[2] = word,
                }
            }
            0x20..=0x3f => {
                self.packet.push(word);
                let quad = command & 8 != 0;
                let textured = command & 4 != 0;
                let shaded = command & 16 != 0;
                let count = if quad { 4 } else { 3 };
                let length = 1 + count * (1 + usize::from(textured)) + if shaded { count - 1 } else { 0 };
                if self.packet.len() == length {
                    let mut vertices = [Vertex::default(); 4];
                    let mut cursor = 1;
                    let mut color = self.packet[0];
                    let mut palette = 0;
                    let mut texture_mode = self.draw_mode;
                    for (index, vertex) in vertices.iter_mut().take(count).enumerate() {
                        if shaded && index > 0 {
                            color = self.packet[cursor];
                            cursor += 1;
                        }
                        vertex.color = color;
                        vertex.position = self.vertex(self.packet[cursor]);
                        cursor += 1;
                        if textured {
                            let uv = self.packet[cursor];
                            cursor += 1;
                            vertex.uv = (uv as u8, (uv >> 8) as u8);
                            if index == 0 {
                                palette = uv >> 16;
                            } else if index == 1 {
                                texture_mode = (texture_mode & !0x1ff) | ((uv >> 16) & 0x1ff);
                            }
                        }
                    }
                    if textured {
                        self.draw_mode = texture_mode;
                    }
                    let texture = textured.then_some(Texture { mode: texture_mode, palette, raw: command & 1 != 0 });
                    let blend = (command & 2 != 0).then_some((texture_mode >> 5) & 3);
                    self.packet.clear();
                    self.triangle([vertices[0], vertices[1], vertices[2]], shaded, texture, blend);
                    if quad {
                        self.triangle([vertices[1], vertices[2], vertices[3]], shaded, texture, blend);
                    }
                }
            }
            0x64..=0x67 | 0x6c..=0x6f | 0x74..=0x77 | 0x7c..=0x7f => {
                self.packet.push(word);
                let size_code = (command >> 3) & 3;
                if self.packet.len() == if size_code == 0 { 4 } else { 3 } {
                    let header = self.packet[0];
                    let position = self.vertex(self.packet[1]);
                    let texture = self.packet[2];
                    let size = if size_code == 0 {
                        let size = self.packet[3];
                        ((size & 0x3ff) as i32, ((size >> 16) & 0x1ff) as i32)
                    } else {
                        let fixed = [0, 1, 8, 16][size_code as usize];
                        (fixed, fixed)
                    };
                    self.packet.clear();
                    self.textured_rectangle(header, position, texture, size);
                }
            }
            0x80..=0x9f => {
                self.packet.push(word);
                if self.packet.len() == 4 {
                    let source = self.packet[1];
                    let destination = self.packet[2];
                    let size = self.packet[3];
                    self.packet.clear();
                    self.copy_vram(source, destination, size);
                }
            }
            0x02 | 0x60 | 0xa0 | 0xc0..=0xdf => {
                self.packet.push(word);
                if self.packet.len() == 3 {
                    let header = self.packet[0];
                    let position = self.packet[1];
                    let size = self.packet[2];
                    self.packet.clear();
                    self.draw_packet(command, header, position, size);
                }
            }
            _ => return Err(Error::UnsupportedGpuCommand { port: "GP0", word }),
        }
        Ok(())
    }

    fn copy_vram(&mut self, source: u32, destination: u32, size: u32) {
        let width = ((size as usize).wrapping_sub(1) & (WIDTH - 1)) + 1;
        let height = (((size >> 16) as usize).wrapping_sub(1) & (HEIGHT - 1)) + 1;
        let (sx, sy) = (source as usize & (WIDTH - 1), (source >> 16) as usize & (HEIGHT - 1));
        let (dx, dy) = (destination as usize & (WIDTH - 1), (destination >> 16) as usize & (HEIGHT - 1));
        let mut pixels = [0; 128];
        for y in 0..height {
            let from = ((sy + y) % HEIGHT) * WIDTH;
            let to = ((dy + y) % HEIGHT) * WIDTH;
            for start in (0..width).step_by(pixels.len()) {
                let count = pixels.len().min(width - start);
                for (x, pixel) in pixels[..count].iter_mut().enumerate() {
                    *pixel = self.vram[from + (sx + start + x) % WIDTH];
                }
                for (x, &pixel) in pixels[..count].iter().enumerate() {
                    write_pixel(&mut self.vram[to + (dx + start + x) % WIDTH], pixel, self.mask);
                }
            }
        }
    }

    fn draw_packet(&mut self, command: u32, color: u32, position: u32, size: u32) {
        let x = position as usize & 0x3ff;
        let y = (position as usize >> 16) & 0x1ff;
        let w = size as usize & 0x3ff;
        let h = (size as usize >> 16) & 0x1ff;
        let pixel = rgb15(color);
        match command {
            0xa0 => self.upload = Some(VramTransfer::new(x, y, w, h)),
            0xc0..=0xdf => self.download = Some(VramTransfer::new(x, y, w, h)),
            0x02 => {
                for row in y..y + h {
                    for col in (x & !15)..(x & !15) + ((w + 15) & !15) {
                        self.vram[(row % HEIGHT) * WIDTH + col % WIDTH] = pixel;
                    }
                }
            }
            0x60 => {
                let x = (position as u16 as i16 as i32) + self.draw_origin.0;
                let y = ((position >> 16) as i16 as i32) + self.draw_origin.1;
                for row in y.max(self.draw_min.1)..(y + h as i32).min(self.draw_max.1 + 1) {
                    for col in x.max(self.draw_min.0)..(x + w as i32).min(self.draw_max.0 + 1) {
                        write_pixel(&mut self.vram[row as usize * WIDTH + col as usize], pixel, self.mask);
                    }
                }
            }
            _ => unreachable!(),
        }
    }

    fn textured_rectangle(&mut self, header: u32, (x, y): (i32, i32), texture: u32, (w, h): (i32, i32)) {
        let u0 = texture as u8;
        let v0 = (texture >> 8) as u8;
        let palette = texture >> 16;
        let mode = self.draw_mode;
        let raw = header & (1 << 24) != 0;
        let transparent = header & (1 << 25) != 0;
        for row in y.max(self.draw_min.1)..(y + h).min(self.draw_max.1 + 1) {
            for col in x.max(self.draw_min.0)..(x + w).min(self.draw_max.0 + 1) {
                let du = (col - x) as u8;
                let dv = (row - y) as u8;
                let u = if mode & (1 << 12) != 0 { u0.wrapping_sub(du) } else { u0.wrapping_add(du) };
                let v = if mode & (1 << 13) != 0 { v0.wrapping_sub(dv) } else { v0.wrapping_add(dv) };
                let texel = self.texel(mode, palette, u, v);
                if texel == 0 {
                    continue;
                }
                let color = if raw { texel } else { modulate(texel, header) };
                let destination = &mut self.vram[row as usize * WIDTH + col as usize];
                let pixel = if transparent && texel & 0x8000 != 0 {
                    blend_pixel(*destination, color, (mode >> 5) & 3) | 0x8000
                } else {
                    color
                };
                write_pixel(destination, pixel, self.mask);
            }
        }
    }

    fn texel(&self, mode: u32, palette: u32, u: u8, v: u8) -> u16 {
        let apply_window = |coord: u8, shift| {
            let mask = ((self.texture_window >> shift) as usize & 31) << 3;
            let offset = ((self.texture_window >> (shift + 10)) as usize & 31) << 3;
            (usize::from(coord) & !mask) | (offset & mask)
        };
        let u = apply_window(u, 0);
        let v = apply_window(v, 5);
        let page_x = (mode as usize & 15) * 64;
        let page_y = ((mode as usize >> 4) & 1) * 256;
        let pixel = |x: usize, y: usize| self.vram[(y % HEIGHT) * WIDTH + x % WIDTH];
        let index = match (mode >> 7) & 3 {
            0 => (pixel(page_x + u / 4, page_y + v) >> ((u % 4) * 4)) & 15,
            1 => (pixel(page_x + u / 2, page_y + v) >> ((u % 2) * 8)) & 255,
            _ => return pixel(page_x + u, page_y + v),
        };
        let palette_x = (palette as usize & 63) * 16;
        let palette_y = (palette as usize >> 6) & 511;
        pixel(palette_x + usize::from(index), palette_y)
    }

    fn vertex(&self, word: u32) -> (i32, i32) {
        (
            signed_11(word) + self.draw_origin.0,
            signed_11(word >> 16) + self.draw_origin.1,
        )
    }

    fn line(&mut self, start: (i32, i32), end: (i32, i32), color: u16) {
        let dx = end.0 - start.0;
        let dy = end.1 - start.1;
        if dx.abs() >= WIDTH as i32 || dy.abs() >= HEIGHT as i32 {
            return;
        }
        let steps = dx.abs().max(dy.abs());
        let denominator = steps.max(1);
        for i in 0..=steps {
            let x = start.0 + (dx * i + dx.signum() * (denominator / 2)) / denominator;
            let y = start.1 + (dy * i + dy.signum() * (denominator / 2)) / denominator;
            if (self.draw_min.0..=self.draw_max.0).contains(&x)
                && (self.draw_min.1..=self.draw_max.1).contains(&y)
            {
                write_pixel(&mut self.vram[y as usize * WIDTH + x as usize], color, self.mask);
            }
        }
    }

    fn triangle(&mut self, mut vertices: [Vertex; 3], shaded: bool, texture: Option<Texture>, blend: Option<u32>) {
        let [a, b, c] = vertices.map(|vertex| vertex.position);
        let area = edge(a, b, c);
        if area == 0 {
            return;
        }
        if area < 0 {
            vertices.swap(1, 2);
        }
        let [a, b, c] = vertices.map(|vertex| vertex.position);
        let min_x = a.0.min(b.0).min(c.0);
        let max_x = a.0.max(b.0).max(c.0);
        let min_y = a.1.min(b.1).min(c.1);
        let max_y = a.1.max(b.1).max(c.1);
        if max_x - min_x >= WIDTH as i32 || max_y - min_y >= HEIGHT as i32 {
            return;
        }
        let edges = [(b, c), (c, a), (a, b)];
        let inclusive = edges.map(|(start, end)| end.1 < start.1 || (end.1 == start.1 && end.0 > start.0));
        let area = area.unsigned_abs();
        // Each interpolation uses the same denominator. A reciprocal rounded
        // down gives the exact integer quotient after at most one correction.
        let reciprocal = (1_u64 << 32) / u64::from(area);
        let left = min_x.max(self.draw_min.0);
        let right = max_x.min(self.draw_max.0);
        let top = min_y.max(self.draw_min.1);
        let bottom = max_y.min(self.draw_max.1);
        let step_x = edges.map(|(start, end)| start.1 - end.1);
        let step_y = edges.map(|(start, end)| end.0 - start.0);
        let mut row_weights = edges.map(|(start, end)| edge(start, end, (left, top)));
        for y in top..=bottom {
            let mut next_weights = row_weights;
            for i in 0..3 {
                row_weights[i] += step_y[i];
            }
            for x in left..=right {
                let weights = next_weights;
                for i in 0..3 {
                    next_weights[i] += step_x[i];
                }
                if weights.into_iter().zip(inclusive).any(|(value, edge)| value < 0 || (value == 0 && !edge)) {
                    continue;
                }
                let interpolate = |values: [u8; 3]| {
                    let numerator = weights.into_iter().zip(values)
                        .map(|(weight, value)| weight as u32 * u32::from(value))
                        .sum::<u32>();
                    let estimate = ((u64::from(numerator) * reciprocal) >> 32) as u32;
                    (estimate + u32::from(numerator - estimate * area >= area)) as u8
                };
                let shade = if shaded {
                    [0, 8, 16].into_iter().fold(0, |color, shift| {
                        color | (u32::from(interpolate(vertices.map(|v| (v.color >> shift) as u8))) << shift)
                    })
                } else {
                    vertices[0].color
                };
                let (color, blend) = if let Some(texture) = texture {
                    let u = interpolate(vertices.map(|v| v.uv.0));
                    let v = interpolate(vertices.map(|v| v.uv.1));
                    let texel = self.texel(texture.mode, texture.palette, u, v);
                    if texel == 0 {
                        continue;
                    }
                    let color = if texture.raw { texel } else { modulate(texel, shade) };
                    (color, blend.filter(|_| texel & 0x8000 != 0))
                } else {
                    (rgb15(shade), blend)
                };
                let destination = &mut self.vram[y as usize * WIDTH + x as usize];
                let pixel = blend.map_or(color, |mode| blend_pixel(*destination, color, mode) | (color & 0x8000));
                write_pixel(destination, pixel, self.mask);
            }
        }
    }

    pub fn display_size(&self) -> [usize; 2] {
        let width = if self.mode & 0x40 != 0 { 368 } else { [256, 320, 512, 640][(self.mode & 3) as usize] };
        let height = if self.mode & 0x24 == 0x24 { 480 } else { 240 };
        [width, height]
    }

    pub fn write_rgb(&self, image: &mut Vec<u8>) {
        let [width, height] = self.display_size();
        image.reserve(width * height * 3);
        for y in self.display.1..self.display.1 + height {
            if self.mode & 0x10 != 0 && !self.disabled {
                for index in 0..width * 3 {
                    let byte = self.display.0 * 2 + index;
                    let word = self.vram[(y % HEIGHT) * WIDTH + (byte / 2) % WIDTH];
                    image.push(word.to_le_bytes()[byte % 2]);
                }
                continue;
            }
            for x in self.display.0..self.display.0 + width {
                let pixel = if self.disabled { 0 } else { self.vram[(y % HEIGHT) * WIDTH + x % WIDTH] };
                for shift in [0, 5, 10] {
                    let value = ((pixel >> shift) & 31) as u8;
                    image.push((value << 3) | (value >> 2));
                }
            }
        }
    }

    pub fn ppm(&self) -> Vec<u8> {
        let [width, height] = self.display_size();
        let mut image = format!("P6\n{width} {height}\n255\n").into_bytes();
        self.write_rgb(&mut image);
        image
    }
}

fn drawing_coordinate(word: u32) -> (i32, i32) {
    ((word & 0x3ff) as i32, ((word >> 10) & 0x1ff) as i32)
}


fn signed_11(value: u32) -> i32 {
    ((value << 21) as i32) >> 21
}

fn rgb15(color: u32) -> u16 {
    ((color >> 3) & 31 | (color >> 6) & 0x3e0 | (color >> 9) & 0x7c00) as u16
}

fn edge(start: (i32, i32), end: (i32, i32), point: (i32, i32)) -> i32 {
    (end.0 - start.0) * (point.1 - start.1) - (end.1 - start.1) * (point.0 - start.0)
}


fn write_pixel(destination: &mut u16, pixel: u16, mask: u16) {
    if mask & 2 == 0 || *destination & 0x8000 == 0 {
        *destination = pixel | ((mask & 1) << 15);
    }
}


fn blend_pixel(background: u16, foreground: u16, mode: u32) -> u16 {
    let mut pixel = 0;
    for shift in [0, 5, 10] {
        let back = i32::from((background >> shift) & 31);
        let front = i32::from((foreground >> shift) & 31);
        let mixed = match mode {
            0 => (back >> 1) + (front >> 1),
            1 => back + front,
            2 => back - front,
            _ => back + (front >> 2),
        };
        pixel |= (mixed.clamp(0, 31) as u16) << shift;
    }
    pixel
}


fn modulate(texel: u16, color: u32) -> u16 {
    let mut pixel = texel & 0x8000;
    for channel in 0..3 {
        let base = u32::from((texel >> (channel * 5)) & 31);
        let shade = (color >> (channel * 8)) & 255;
        pixel |= ((base * shade / 128).min(31) as u16) << (channel * 5);
    }
    pixel
}
