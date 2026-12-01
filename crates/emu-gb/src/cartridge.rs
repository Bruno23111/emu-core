/// Minimum number of bytes required to contain a valid Game Boy cartridge header (`0x0000..=0x014F`).
const MIN_HEADER_SIZE: usize = 0x0150;

/// Size of a single ROM bank (16 KiB).
const ROM_BANK_SIZE: usize = 0x4000;

/// Size of a single External RAM bank (8 KiB).
const RAM_BANK_SIZE: usize = 0x2000;

/// Maximum ROM size for ROM-only cartridges (32 KiB).
pub const MAX_ROM_ONLY_SIZE: usize = 0x8000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
enum MapperKind {
    RomOnly,
    Mbc1,
    Mbc3,
}

/// Game Boy cartridge abstraction supporting ROM-only and MBC1 mappers.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Cartridge {
    #[serde(with = "crate::state::hex_bytes")]
    rom: Vec<u8>,
    #[serde(with = "crate::state::hex_bytes")]
    ram: Vec<u8>,
    mapper: MapperKind,
    ram_enabled: bool,
    rom_bank_low: u8,
    ram_or_upper_bank: u8,
    banking_mode: u8,
}

impl Cartridge {
    pub(crate) fn ram(&self) -> &[u8] { &self.ram }
    pub(crate) fn set_ram(&mut self, ram: Vec<u8>) { self.ram = ram; }
    pub(crate) fn rom_id(&self) -> u64 {
        self.rom.iter().fold(0xcbf29ce484222325, |hash, byte| {
            (hash ^ u64::from(*byte)).wrapping_mul(0x100000001b3)
        })
    }

    /// Creates an empty 32 KiB ROM-only cartridge filled with `0xFF`.
    pub fn empty() -> Self {
        Self {
            rom: vec![0xFF; MAX_ROM_ONLY_SIZE],
            ram: Vec::new(),
            mapper: MapperKind::RomOnly,
            ram_enabled: false,
            rom_bank_low: 1,
            ram_or_upper_bank: 0,
            banking_mode: 0,
        }
    }

    /// Loads and validates a Game Boy ROM image (ROM-only or MBC1).
    pub fn from_bytes(data: &[u8]) -> Result<Self, String> {
        if data.len() < MIN_HEADER_SIZE {
            return Err(format!(
                "ROM inválida: tamanho muito pequeno ({} bytes; mínimo de {} bytes para o cabeçalho)",
                data.len(),
                MIN_HEADER_SIZE
            ));
        }

        let cart_type = data[0x0147];
        let mapper = match cart_type {
            0x00 | 0x08 | 0x09 => MapperKind::RomOnly,
            0x01 | 0x02 | 0x03 => MapperKind::Mbc1,
            0x0F | 0x10 | 0x11 | 0x12 | 0x13 => MapperKind::Mbc3,
            _ => {
                return Err(format!(
                    "Tipo de cartucho 0x{:02X} ainda não suportado (suportados: ROM-only, MBC1 e MBC3)",
                    cart_type
                ));
            }
        };

        if mapper == MapperKind::RomOnly && data.len() > MAX_ROM_ONLY_SIZE {
            return Err(format!(
                "ROM-only inválida: tamanho de {} bytes excede 32 KiB ({} bytes)",
                data.len(),
                MAX_ROM_ONLY_SIZE
            ));
        }

        // Pad ROM to at least 32 KiB and a multiple of 16 KiB bank size.
        let padded_len = data.len().max(MAX_ROM_ONLY_SIZE).next_multiple_of(ROM_BANK_SIZE);
        let mut rom = vec![0xFF; padded_len];
        rom[..data.len()].copy_from_slice(data);

        let ram_size = decode_ram_size(data[0x0149], cart_type);
        let ram = vec![0x00; ram_size];

        Ok(Self {
            rom,
            ram,
            mapper,
            ram_enabled: false,
            rom_bank_low: 1,
            ram_or_upper_bank: 0,
            banking_mode: 0,
        })
    }

    /// Reads a byte from ROM space (`0x0000..=0x7FFF`).
    pub fn read(&self, addr: u16) -> u8 {
        match self.mapper {
            MapperKind::RomOnly => self.rom.get(addr as usize).copied().unwrap_or(0xFF),
            MapperKind::Mbc1 => {
                let bank_count = (self.rom.len() / ROM_BANK_SIZE).max(1);
                let bank = match addr {
                    0x0000..=0x3FFF => {
                        if self.banking_mode == 1 {
                            ((self.ram_or_upper_bank as usize) << 5) % bank_count
                        } else {
                            0
                        }
                    }
                    0x4000..=0x7FFF => {
                        let low = (self.rom_bank_low & 0x1F).max(1) as usize;
                        let high = (self.ram_or_upper_bank as usize) << 5;
                        (high | low) % bank_count
                    }
                    _ => 0,
                };
                let offset = bank * ROM_BANK_SIZE + (addr as usize & 0x3FFF);
                self.rom.get(offset).copied().unwrap_or(0xFF)
            }
            MapperKind::Mbc3 => {
                let bank_count = (self.rom.len() / ROM_BANK_SIZE).max(1);
                let bank = match addr {
                    0x0000..=0x3FFF => 0,
                    0x4000..=0x7FFF => ((self.rom_bank_low & 0x7F).max(1) as usize) % bank_count,
                    _ => 0,
                };
                let offset = bank * ROM_BANK_SIZE + (addr as usize & 0x3FFF);
                self.rom.get(offset).copied().unwrap_or(0xFF)
            }
        }
    }

    /// Handles writes to ROM control registers (`0x0000..=0x7FFF`).
    pub fn write(&mut self, addr: u16, val: u8) {
        match self.mapper {
            MapperKind::RomOnly => {}
            MapperKind::Mbc1 => match addr {
                0x0000..=0x1FFF => {
                    self.ram_enabled = (val & 0x0F) == 0x0A;
                }
                0x2000..=0x3FFF => {
                    let low = val & 0x1F;
                    self.rom_bank_low = if low == 0 { 1 } else { low };
                }
                0x4000..=0x5FFF => {
                    self.ram_or_upper_bank = val & 0x03;
                }
                0x6000..=0x7FFF => {
                    self.banking_mode = val & 0x01;
                }
                _ => {}
            },
            MapperKind::Mbc3 => match addr {
                0x0000..=0x1FFF => {
                    self.ram_enabled = (val & 0x0F) == 0x0A;
                }
                0x2000..=0x3FFF => {
                    let bank = val & 0x7F;
                    self.rom_bank_low = if bank == 0 { 1 } else { bank };
                }
                0x4000..=0x5FFF => {
                    self.ram_or_upper_bank = val & 0x0F;
                }
                _ => {}
            },
        }
    }

    /// Reads a byte from External Cartridge RAM (`0xA000..=0xBFFF`).
    pub fn read_ram(&self, addr: u16) -> u8 {
        if self.ram.is_empty() || (self.mapper != MapperKind::RomOnly && !self.ram_enabled) {
            return 0xFF;
        }
        if self.mapper == MapperKind::Mbc3 && self.ram_or_upper_bank >= 0x08 {
            return 0x00; // RTC stub
        }
        let offset = self.ram_offset(addr);
        self.ram.get(offset).copied().unwrap_or(0xFF)
    }

    /// Writes a byte to External Cartridge RAM (`0xA000..=0xBFFF`).
    pub fn write_ram(&mut self, addr: u16, val: u8) {
        if self.ram.is_empty() || (self.mapper != MapperKind::RomOnly && !self.ram_enabled) {
            return;
        }
        if self.mapper == MapperKind::Mbc3 && self.ram_or_upper_bank >= 0x08 {
            return;
        }
        let offset = self.ram_offset(addr);
        if let Some(slot) = self.ram.get_mut(offset) {
            *slot = val;
        }
    }

    fn ram_offset(&self, addr: u16) -> usize {
        let bank_count = (self.ram.len() / RAM_BANK_SIZE).max(1);
        let bank = match self.mapper {
            MapperKind::Mbc1 if self.banking_mode == 1 => {
                (self.ram_or_upper_bank as usize) % bank_count
            }
            MapperKind::Mbc3 => (self.ram_or_upper_bank as usize) % bank_count,
            _ => 0,
        };
        bank * RAM_BANK_SIZE + ((addr - 0xA000) as usize)
    }
}

fn decode_ram_size(code: u8, cart_type: u8) -> usize {
    let has_ram = matches!(cart_type, 0x02 | 0x03 | 0x08 | 0x09 | 0x10 | 0x12 | 0x13);
    if !has_ram {
        return 0;
    }
    match code {
        0x00 => 0,
        0x01 => 0x0800,  // 2 KiB
        0x02 => 0x2000,  // 8 KiB
        0x03 => 0x8000,  // 32 KiB (4 banks)
        0x04 => 0x20000, // 128 KiB (16 banks)
        0x05 => 0x10000, // 64 KiB (8 banks)
        _ => 0x2000,
    }
}
