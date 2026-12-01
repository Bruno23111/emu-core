const MIN_LOROM_SIZE: usize = 0x8000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MappingMode {
    LoRom,
    HiRom,
}

/// SNES cartridge supporting LoROM and HiROM mapping (with optional 512-byte SMC header stripping).
#[derive(Debug, Clone)]
pub struct Cartridge {
    rom: Vec<u8>,
    sram: Vec<u8>,
    pub mapping: MappingMode,
}

impl Cartridge {
    pub fn empty() -> Self {
        Self {
            rom: vec![0x00; MIN_LOROM_SIZE],
            sram: vec![0x00; 0x8000],
            mapping: MappingMode::LoRom,
        }
    }

    pub fn from_bytes(raw: &[u8]) -> Result<Self, String> {
        // Strip 512-byte SMC copier header if present.
        let data = if raw.len() > 512 && (raw.len() % 1024) == 512 {
            &raw[512..]
        } else {
            raw
        };

        if data.len() < MIN_LOROM_SIZE {
            return Err(format!(
                "ROM SNES inválida: tamanho muito pequeno ({} bytes; mínimo de {} bytes)",
                data.len(),
                MIN_LOROM_SIZE
            ));
        }

        let mapping = detect_mapping(data);
        let header_base = match mapping {
            MappingMode::LoRom => 0x7FC0,
            MappingMode::HiRom => 0xFFC0,
        };
        let cartridge_type = data[header_base + 0x16];
        if matches!(cartridge_type, 0x03 | 0x05) {
            return Err(
                "Este cartucho exige um coprocessador DSP que o núcleo SNES ainda não suporta."
                    .into(),
            );
        }
        let sram_size = if data.len() > header_base + 0x18 {
            let code = data[header_base + 0x18];
            if code == 0 {
                0
            } else {
                (1024usize << (code.min(8) as usize)).max(0x800)
            }
        } else {
            0x2000
        };

        Ok(Self {
            rom: data.to_vec(),
            sram: vec![0x00; sram_size],
            mapping,
        })
    }

    pub fn read_rom(&self, bank: u8, addr: u16) -> u8 {
        if self.rom.is_empty() {
            return 0x00;
        }
        let offset = match self.mapping {
            MappingMode::LoRom => {
                let b = (bank & 0x7F) as usize;
                (b * 0x8000) + ((addr & 0x7FFF) as usize)
            }
            MappingMode::HiRom => {
                let b = (bank & 0x3F) as usize;
                (b * 0x10000) + (addr as usize)
            }
        };
        self.rom[offset % self.rom.len()]
    }

    pub(crate) fn rom_id(&self) -> u64 {
        // FNV-1a over the mapped ROM, independent of the copier header and filename.
        self.rom.iter().fold(0xcbf29ce484222325, |hash, byte| {
            (hash ^ u64::from(*byte)).wrapping_mul(0x100000001b3)
        })
    }

    pub(crate) fn sram(&self) -> &[u8] {
        &self.sram
    }

    pub(crate) fn sram_mut(&mut self) -> &mut [u8] {
        &mut self.sram
    }

    pub fn read_sram(&self, bank: u8, addr: u16) -> u8 {
        if self.sram.is_empty() {
            return 0xFF;
        }
        let offset = match self.mapping {
            MappingMode::LoRom => ((bank & 0x0F) as usize) * 0x8000 + ((addr & 0x7FFF) as usize),
            MappingMode::HiRom => ((bank & 0x0F) as usize) * 0x2000 + ((addr & 0x1FFF) as usize),
        };
        self.sram[offset % self.sram.len()]
    }

    pub fn write_sram(&mut self, bank: u8, addr: u16, val: u8) {
        if self.sram.is_empty() {
            return;
        }
        let len = self.sram.len();
        let offset = match self.mapping {
            MappingMode::LoRom => ((bank & 0x0F) as usize) * 0x8000 + ((addr & 0x7FFF) as usize),
            MappingMode::HiRom => ((bank & 0x0F) as usize) * 0x2000 + ((addr & 0x1FFF) as usize),
        };
        self.sram[offset % len] = val;
    }
}

fn detect_mapping(data: &[u8]) -> MappingMode {
    let lo_score = score_header(data, 0x7FC0, MappingMode::LoRom);
    let hi_score = score_header(data, 0xFFC0, MappingMode::HiRom);
    if hi_score > lo_score {
        MappingMode::HiRom
    } else {
        MappingMode::LoRom
    }
}

fn score_header(data: &[u8], base: usize, mode: MappingMode) -> i32 {
    if data.len() < base + 0x40 {
        return -100;
    }
    let mut score = 0i32;
    let map_byte = data[base + 0x15];
    match mode {
        MappingMode::LoRom if (map_byte & 0x01) == 0 => score += 4,
        MappingMode::HiRom if (map_byte & 0x01) == 1 => score += 4,
        _ => {}
    }

    let comp = u16::from_le_bytes([data[base + 0x1C], data[base + 0x1D]]);
    let csum = u16::from_le_bytes([data[base + 0x1E], data[base + 0x1F]]);
    if comp ^ csum == 0xFFFF {
        score += 8;
    }

    let reset_vec = u16::from_le_bytes([data[base + 0x3C], data[base + 0x3D]]);
    if reset_vec >= 0x8000 {
        score += 2;
    }
    score
}
