#![forbid(unsafe_code)]

mod cdrom;
pub mod disc;
mod dma;
mod gpu;
mod gte;
mod joy;
mod mdec;
mod memory_card;
mod spu;
mod timers;

use cdrom::CdRom;
use dma::Dma;
use gpu::Gpu;
use gte::Gte;
use joy::Joy;
use mdec::Mdec;
use spu::Spu;
use timers::Timers;

pub const CPU_CLOCK_HZ: u32 = 33_868_800;

const RAM_SIZE: usize = 2 * 1024 * 1024;
const HEADER_SIZE: usize = 0x800;
const BIOS_SIZE: usize = 512 * 1024;
const RESET_VECTOR: u32 = 0xbfc0_0000;
const STATUS: usize = 12;
const CAUSE: usize = 13;
const EPC: usize = 14;
const BEV: u32 = 1 << 22;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    InvalidBiosSize(usize),
    InvalidExecutable(&'static str),
    UnmappedAddress(u32),
    UnalignedAddress(u32),
    UnsupportedInstruction { pc: u32, opcode: u32 },
    ArithmeticOverflow(u32),
    UnsupportedDma { channel: usize, control: u32 },
    DmaListLoop(u32),
    UnsupportedGpuCommand { port: &'static str, word: u32 },
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidBiosSize(size) => write!(f, "BIOS tem {size} bytes. Esperados {BIOS_SIZE} bytes"),
            Self::InvalidExecutable(reason) => write!(f, "PS-X EXE inválido: {reason}"),
            Self::UnmappedAddress(address) => write!(f, "endereço não mapeado: {address:#010x}"),
            Self::UnalignedAddress(address) => write!(f, "endereço desalinhado: {address:#010x}"),
            Self::UnsupportedInstruction { pc, opcode } => {
                write!(f, "instrução não implementada {opcode:#010x} em {pc:#010x}")
            }
            Self::UnsupportedDma { channel, control } => write!(f, "DMA {channel} não implementado para CHCR={control:#010x}"),
            Self::DmaListLoop(address) => write!(f, "lista DMA circular em {address:#010x}"),
            Self::UnsupportedGpuCommand { port, word } => write!(f, "comando {port} não implementado: {word:#010x}"),
            Self::ArithmeticOverflow(pc) => write!(f, "overflow aritmético em {pc:#010x}"),
        }
    }
}

impl std::error::Error for Error {}

pub struct Ps1 {
    ram: Vec<u8>,
    scratchpad: [u8; 1024],
    bios: Option<Box<[u8]>>,
    cop0: [u32; 32],
    delay_slot: bool,
    gpu: Gpu,
    gte: Gte,
    joy: Joy,
    mdec: Mdec,
    spu: Spu,
    timers: Timers,
    reached_vblank: bool,
    dma: Dma,
    cdrom: CdRom,
    memory_control: [u32; 9],
    ram_size_control: u32,
    cache_control: u32,
    irq_status: u16,
    irq_mask: u16,
    debug_output: Vec<u8>,
    hi: u32,
    lo: u32,
    registers: [u32; 32],
    pc: u32,
    next_pc: u32,
    pending_load: Option<(usize, u32)>,
}

impl Ps1 {
    fn new(pc: u32) -> Self {
        let mut cop0 = [0; 32];
        cop0[15] = 2; // Processor revision.
        Self {
            ram: vec![0; RAM_SIZE],
            scratchpad: [0; 1024],
            bios: None,
            cop0,
            delay_slot: false,
            gpu: Gpu::new(),
            gte: Gte::new(),
            joy: Joy::default(),
            mdec: Mdec::new(),
            spu: Spu::new(),
            timers: Timers::new(),
            reached_vblank: false,
            dma: Dma::new(),
            cdrom: CdRom::new(),
            memory_control: [0; 9],
            ram_size_control: 0,
            cache_control: 0,
            irq_status: 0,
            irq_mask: 0,
            debug_output: Vec::new(),
            hi: 0,
            lo: 0,
            registers: [0; 32],
            pc,
            next_pc: pc.wrapping_add(4),
            pending_load: None,
        }
    }

    pub fn from_bios(bytes: &[u8]) -> Result<Self, Error> {
        if bytes.len() != BIOS_SIZE {
            return Err(Error::InvalidBiosSize(bytes.len()));
        }
        let mut machine = Self::new(RESET_VECTOR);
        machine.bios = Some(bytes.into());
        machine.cop0[STATUS] = BEV;
        Ok(machine)
    }

    pub fn from_executable(bytes: &[u8]) -> Result<Self, Error> {
        if bytes.len() < HEADER_SIZE || !bytes.starts_with(b"PS-X EXE") {
            return Err(Error::InvalidExecutable("cabeçalho ausente ou incompleto"));
        }
        let header = |offset| {
            u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap())
        };
        let pc = header(0x10);
        let destination = header(0x18);
        let size = header(0x1c) as usize;
        let payload = bytes[HEADER_SIZE..]
            .get(..size)
            .filter(|slice| !slice.is_empty())
            .ok_or(Error::InvalidExecutable("dados ausentes ou truncados"))?;

        let mut machine = Self::new(pc);
        Self::ram_offset(pc, 4)?;
        let offset = Self::ram_offset(destination, 1)?;
        let end = offset.checked_add(payload.len())
            .ok_or(Error::InvalidExecutable("dados excedem a RAM"))?;
        let target = machine.ram.get_mut(offset..end)
            .ok_or(Error::InvalidExecutable("dados excedem a RAM"))?;
        target.copy_from_slice(payload);
        let bss_size = header(0x2c) as usize;
        if bss_size != 0 {
            let start = Self::ram_offset(header(0x28), 1)?;
            let end = start.checked_add(bss_size)
                .ok_or(Error::InvalidExecutable("BSS excede a RAM"))?;
            machine.ram.get_mut(start..end)
                .ok_or(Error::InvalidExecutable("BSS excede a RAM"))?
                .fill(0);
        }

        machine.registers[4] = 1;
        machine.registers[28] = header(0x14);
        let stack_base = header(0x30);
        if stack_base != 0 {
            let stack = stack_base.wrapping_add(header(0x34));
            machine.registers[29] = stack;
            machine.registers[30] = stack;
        }
        Ok(machine)
    }

    pub fn insert_disc(&mut self, disc: disc::Disc) {
        self.cdrom.insert(disc);
    }

    /// Mounts a raw 128 KiB Memory Card in slot 1, creating it if needed.
    pub fn mount_memory_card(&mut self, path: &std::path::Path) -> std::io::Result<()> {
        self.joy.memory_card = Some(memory_card::MemoryCard::open(path)?);
        Ok(())
    }

    pub fn take_memory_card_error(&mut self) -> Option<String> {
        self.joy.memory_card.as_mut().and_then(memory_card::MemoryCard::take_error)
    }

    /// Pressed digital pad buttons in PS1 serial order, with one meaning pressed.
    pub fn set_pad_buttons(&mut self, pressed: u16) {
        self.joy.set_buttons(pressed);
    }

    pub fn pc(&self) -> u32 {
        self.pc
    }

    pub fn registers(&self) -> &[u32; 32] {
        &self.registers
    }

    pub fn render_rgb(&self, pixels: &mut Vec<u8>) -> [usize; 2] {
        pixels.clear();
        self.gpu.write_rgb(pixels);
        self.gpu.display_size()
    }

    /// Run through the next vertical blank and return the elapsed emulated CPU clocks.
    pub fn run_frame(&mut self) -> Result<u32, Error> {
        const LIMIT: u32 = 1_000_000;
        for clocks in 1..=LIMIT {
            self.step()?;
            if self.reached_vblank {
                return Ok(clocks);
            }
        }
        Ok(LIMIT)
    }

    /// Drain interleaved stereo PCM at 44.1 kHz.
    pub fn take_audio_samples(&mut self, output: &mut Vec<f32>) {
        self.spu.take_samples(output);
    }

    pub fn display_ppm(&self) -> Vec<u8> {
        self.gpu.ppm()
    }

    pub fn take_debug_output(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.debug_output)
    }

    pub fn exception_state(&self) -> (u32, u32, u32) {
        (self.cop0[STATUS], self.cop0[CAUSE], self.cop0[EPC])
    }

    pub fn describe_fault(&self, error: Error) -> String {
        let pc = self.pc;
        let opcode = if pc & 3 != 0 {
            None
        } else if Self::is_ram(pc) {
            Some(read_le(&self.ram, Self::ram_index(pc), 4))
        } else if let Ok(Some(offset)) = Self::bios_offset(pc, 4) {
            self.bios.as_ref().map(|bios| read_le(bios, offset, 4))
        } else if let Ok(Some(offset)) = Self::scratch_offset(pc, 4) {
            Some(read_le(&self.scratchpad, offset, 4))
        } else {
            None
        };
        let (sr, cause, epc) = self.exception_state();
        let mut message = format!("PC={pc:#010x} | {error}");
        if let Some(opcode) = opcode {
            use std::fmt::Write;
            let _ = write!(message, " | opcode={opcode:#010x}");
            if matches!(error, Error::UnmappedAddress(_) | Error::UnalignedAddress(_)) {
                let access = match opcode >> 26 {
                    0x20 | 0x24 => Some("leitura de 8 bits"),
                    0x21 | 0x25 => Some("leitura de 16 bits"),
                    0x22 | 0x23 | 0x26 | 0x32 => Some("leitura de palavra"),
                    0x28 => Some("escrita de 8 bits"),
                    0x29 => Some("escrita de 16 bits"),
                    0x2a | 0x2b | 0x2e | 0x3a => Some("escrita de palavra"),
                    _ => None,
                };
                if let Some(access) = access {
                    let _ = write!(message, " ({access})");
                }
            }
        }
        message.push_str(&format!(" | SR={sr:#010x} CAUSE={cause:#010x} EPC={epc:#010x}"));
        message
    }

    pub fn step(&mut self) -> Result<(), Error> {
        if self.spu.tick() {
            self.irq_status |= 1 << 9;
        }
        if self.joy.tick() {
            self.irq_status |= 1 << 7;
        }
        let (pal, pixel_divider) = self.gpu.timing();
        let video_irq = self.timers.tick(pal, pixel_divider);
        self.reached_vblank = video_irq & 1 != 0;
        self.irq_status |= video_irq;
        if self.cdrom.tick() {
            self.irq_status |= 1 << 2;
        }
        let irq = u32::from(self.irq_status & self.irq_mask != 0) << 10;
        self.cop0[CAUSE] = (self.cop0[CAUSE] & !(1 << 10)) | irq;
        let status = self.cop0[STATUS];
        if status & 1 != 0 && status & self.cop0[CAUSE] & 0xff00 != 0 {
            self.raise_exception(0);
            return Ok(());
        }
        match self.execute_instruction() {
            Err(Error::ArithmeticOverflow(_)) => {
                self.raise_exception(12);
                Ok(())
            }
            result => result,
        }
    }

    fn raise_exception(&mut self, code: u32) {
        if let Some((register, value)) = self.pending_load.take() {
            if register != 0 {
                self.registers[register] = value;
            }
        }
        self.cop0[CAUSE] = (self.cop0[CAUSE] & 0xff00) | (code << 2)
            | if self.delay_slot { 1 << 31 } else { 0 };
        self.cop0[EPC] = if self.delay_slot { self.pc.wrapping_sub(4) } else { self.pc };
        let status = self.cop0[STATUS];
        self.cop0[STATUS] = (status & !0x3f) | ((status << 2) & 0x3f);
        self.pc = if status & BEV != 0 { 0xbfc0_0180 } else { 0x8000_0080 };
        self.next_pc = self.pc.wrapping_add(4);
        self.delay_slot = false;
    }

    fn execute_instruction(&mut self) -> Result<(), Error> {
        let pc = self.pc;
        let instruction = if pc & 3 == 0 && Self::is_ram(pc) {
            read_le(&self.ram, Self::ram_index(pc), 4)
        } else {
            self.read(pc, 4)?
        };
        let opcode = instruction >> 26;
        let rs = ((instruction >> 21) & 31) as usize;
        let rt = ((instruction >> 16) & 31) as usize;
        let rd = ((instruction >> 11) & 31) as usize;
        let shift = (instruction >> 6) & 31;
        let immediate = instruction as u16;
        let signed = immediate as i16 as i32 as u32;
        let a = self.registers[rs];
        let b = self.registers[rt];
        let sequential = self.next_pc.wrapping_add(4);
        let mut next = sequential;
        let mut enters_delay_slot = false;
        let mut write = None;
        let mut load = None;
        let unsupported = Error::UnsupportedInstruction { pc: self.pc, opcode: instruction };
        let overflow = Error::ArithmeticOverflow(self.pc);
        let branch_target = self.pc.wrapping_add(4).wrapping_add(signed << 2);

        match opcode {
            0 => {
                let function = instruction & 63;
                let value = match function {
                    0x00 => b << shift,
                    0x02 => b >> shift,
                    0x03 => ((b as i32) >> shift) as u32,
                    0x04 => b << (a & 31),
                    0x06 => b >> (a & 31),
                    0x07 => ((b as i32) >> (a & 31)) as u32,
                    0x08 | 0x09 => {
                        enters_delay_slot = true;
                        next = a;
                        sequential
                    }
                    0x0c | 0x0d => {
                        self.raise_exception(if function == 0x0c { 8 } else { 9 });
                        return Ok(());
                    }
                    0x10 => self.hi,
                    0x11 => { self.hi = a; 0 }
                    0x12 => self.lo,
                    0x13 => { self.lo = a; 0 }
                    0x18 | 0x19 => {
                        let product = if function == 0x18 {
                            (i64::from(a as i32) * i64::from(b as i32)) as u64
                        } else {
                            u64::from(a) * u64::from(b)
                        };
                        self.lo = product as u32;
                        self.hi = (product >> 32) as u32;
                        0
                    }
                    0x1a => {
                        let dividend = a as i32;
                        let divisor = b as i32;
                        (self.lo, self.hi) = if divisor == 0 {
                            (if dividend < 0 { 1 } else { u32::MAX }, a)
                        } else {
                            (dividend.wrapping_div(divisor) as u32, dividend.wrapping_rem(divisor) as u32)
                        };
                        0
                    }
                    0x1b => {
                        (self.lo, self.hi) = if b == 0 { (u32::MAX, a) } else { (a / b, a % b) };
                        0
                    }
                    0x20 => (a as i32).checked_add(b as i32).ok_or(overflow)? as u32,
                    0x21 => a.wrapping_add(b),
                    0x22 => (a as i32).checked_sub(b as i32).ok_or(overflow)? as u32,
                    0x23 => a.wrapping_sub(b),
                    0x24 => a & b,
                    0x25 => a | b,
                    0x26 => a ^ b,
                    0x27 => !(a | b),
                    0x2a => u32::from((a as i32) < (b as i32)),
                    0x2b => u32::from(a < b),
                    _ => return Err(unsupported),
                };
                if !matches!(function, 0x08 | 0x11 | 0x13 | 0x18..=0x1b) {
                    write = Some((rd, value));
                }
            }
            0x01 if matches!(rt, 0 | 1 | 16 | 17) => {
                enters_delay_slot = true;
                if ((a as i32) < 0) == (rt & 1 == 0) {
                    next = branch_target;
                }
                if rt >= 16 {
                    write = Some((31, sequential));
                }
            }
            0x02 | 0x03 => {
                enters_delay_slot = true;
                next = (self.next_pc & 0xf000_0000) | ((instruction & 0x03ff_ffff) << 2);
                if opcode == 0x03 {
                    write = Some((31, sequential));
                }
            }
            0x04..=0x07 => {
                enters_delay_slot = true;
                let taken = match opcode {
                    0x04 => a == b,
                    0x05 => a != b,
                    0x06 => (a as i32) <= 0,
                    _ => (a as i32) > 0,
                };
                if taken {
                    next = branch_target;
                }
            }
            0x08..=0x0f => {
                let value = match opcode {
                    0x08 => (a as i32).checked_add(signed as i32).ok_or(overflow)? as u32,
                    0x09 => a.wrapping_add(signed),
                    0x0a => u32::from((a as i32) < (signed as i32)),
                    0x0b => u32::from(a < signed),
                    0x0c => a & u32::from(immediate),
                    0x0d => a | u32::from(immediate),
                    0x0e => a ^ u32::from(immediate),
                    _ => u32::from(immediate) << 16,
                };
                write = Some((rt, value));
            }
            0x10 => match rs {
                0 => load = Some((rt, self.cop0[rd])), // MFC0 follows the load delay.
                4 => match rd {
                    CAUSE => self.cop0[CAUSE] = (self.cop0[CAUSE] & !0x300) | (b & 0x300),
                    8 | EPC | 15 => {} // Read-only registers.
                    _ => self.cop0[rd] = b,
                },
                16 if instruction & 0x01ff_ffff == 0x10 => {
                    let status = self.cop0[STATUS];
                    self.cop0[STATUS] = (status & !0xf) | ((status >> 2) & 0xf);
                }
                _ => return Err(unsupported),
            },
            0x12 => match rs {
                0 => load = Some((rt, self.gte.read_data(rd))),
                2 => load = Some((rt, self.gte.read_control(rd))),
                4 => self.gte.write_data(rd, b),
                6 => self.gte.write_control(rd, b),
                16..=31 if self.gte.execute(instruction) => {}
                _ => return Err(unsupported),
            },
            0x32 => {
                let word = self.read(a.wrapping_add(signed), 4)?;
                self.gte.write_data(rt, word);
            }
            0x3a => self.store(a.wrapping_add(signed), 4, self.gte.read_data(rt))?,
            0x20 | 0x21 | 0x23 | 0x24 | 0x25 => {
                let address = a.wrapping_add(signed);
                let value = match opcode {
                    0x20 => self.read(address, 1)? as i8 as i32 as u32,
                    0x21 => self.read(address, 2)? as i16 as i32 as u32,
                    0x23 => self.read(address, 4)?,
                    0x24 => self.read(address, 1)?,
                    _ => self.read(address, 2)?,
                };
                load = Some((rt, value));
            }
            0x22 | 0x26 => {
                let address = a.wrapping_add(signed);
                let word = self.read(address & !3, 4)?;
                let previous = self.pending_load
                    .filter(|(register, _)| *register == rt && rt != 0)
                    .map_or(b, |(_, value)| value);
                let lane = (address & 3) * 8;
                let value = if opcode == 0x22 {
                    let shift = 24 - lane;
                    (previous & !(u32::MAX << shift)) | (word << shift)
                } else {
                    (previous & !(u32::MAX >> lane)) | (word >> lane)
                };
                load = Some((rt, value));
            }
            0x2a | 0x2e => {
                let address = a.wrapping_add(signed);
                let lane = (address & 3) as usize;
                let bytes = b.to_le_bytes();
                let (start, source) = if opcode == 0x2a {
                    (address & !3, &bytes[3 - lane..])
                } else {
                    (address, &bytes[..4 - lane])
                };
                for (index, &byte) in source.iter().enumerate() {
                    self.store(start + index as u32, 1, u32::from(byte))?;
                }
            }
            0x28 | 0x29 | 0x2b => {
                let width = match opcode {
                    0x28 => 1,
                    0x29 => 2,
                    _ => 4,
                };
                self.store(a.wrapping_add(signed), width, b)?;
            }
            _ => return Err(unsupported),
        }

        // An instruction reads the old register value during a load delay.
        // Its immediate write wins if both write the same register.
        let completed_load = self.pending_load.filter(|(register, _)| {
            !load.is_some_and(|(next_register, _)| next_register == *register)
        });
        for (register, value) in [completed_load, write].into_iter().flatten() {
            if register != 0 {
                self.registers[register] = value;
            }
        }
        self.pending_load = load;
        self.pc = self.next_pc;
        self.next_pc = next;
        self.delay_slot = enters_delay_slot;
        Ok(())
    }

    #[inline]
    fn store(&mut self, address: u32, width: usize, value: u32) -> Result<(), Error> {
        if Self::is_ram(address) {
            let offset = Self::ram_offset(address, width)?;
            // IsC redirects cached RAM writes into the isolated CPU cache.
            if self.cop0[STATUS] & (1 << 16) == 0 || address & 0xe000_0000 == 0xa000_0000 {
                self.ram[offset..offset + width].copy_from_slice(&value.to_le_bytes()[..width]);
            }
            return Ok(());
        }
        self.store_mapped(address, width, value)
    }

    #[inline(never)]
    fn store_mapped(&mut self, address: u32, width: usize, value: u32) -> Result<(), Error> {
        if address == 0xfffe_0130 && width == 4 {
            self.cache_control = value;
            return Ok(());
        }
        if let Some(physical) = Self::io_address(address) {
            match (physical, width) {
                (0x1f80_1000..=0x1f80_1020, 4) if physical & 3 == 0 => {
                    self.memory_control[((physical - 0x1f80_1000) / 4) as usize] = value;
                    return Ok(());
                }
                (0x1f80_1040..=0x1f80_104e, _) => {
                    return self.joy.write(physical - 0x1f80_1040, width, value)
                        .ok_or(Error::UnmappedAddress(address));
                }
                (0x1f80_1060, 4) => {
                    self.ram_size_control = value;
                    return Ok(());
                }
                (0x1f80_1070, 2 | 4) => {
                    self.irq_status &= value as u16;
                    return Ok(());
                }
                (0x1f80_1074, 2 | 4) => {
                    self.irq_mask = value as u16 & 0x7ff;
                    return Ok(());
                }
                (0x1f80_10f4..=0x1f80_10f7, 1 | 2) => {
                    let shift = (physical & 3) * 8;
                    let mask = (u32::MAX >> (32 - width * 8)) << shift;
                    if self.dma.write_interrupt(value << shift, mask) {
                        self.irq_status |= 1 << 3;
                    }
                    return Ok(());
                }
                (0x1f80_1080..=0x1f80_10f4, 4) if physical & 3 == 0 => {
                    if self.dma.write(physical - 0x1f80_1080, value, &mut self.ram, &mut self.gpu, &mut self.cdrom, &mut self.spu, &mut self.mdec)? {
                        self.irq_status |= 1 << 3;
                    }
                    return Ok(());
                }
                (0x1f80_1100..=0x1f80_1128, 2 | 4) => {
                    return self.timers.write(physical - 0x1f80_1100, value as u16)
                        .ok_or(Error::UnmappedAddress(address));
                }
                (0x1f80_1800..=0x1f80_1803, 1) => {
                    let irq = self.cdrom.irq();
                    self.cdrom.write(physical - 0x1f80_1800, value as u8);
                    if !irq && self.cdrom.irq() {
                        self.irq_status |= 1 << 2;
                    }
                    return Ok(());
                }
                (0x1f80_2041, 1) => return Ok(()), // External POST display is absent.
                (0x1f80_1c00..=0x1f80_1dfe, 2 | 4) if physical as usize & (width - 1) == 0 => {
                    let offset = (physical - 0x1f80_1c00) as usize;
                    self.spu.write(offset, value as u16);
                    if width == 4 {
                        self.spu.write(offset + 2, (value >> 16) as u16);
                    }
                    return Ok(());
                }
                (0x1f80_2080, 1) => {
                    self.debug_output.push(value as u8);
                    return Ok(());
                }
                (0x1f80_1810, 4) => return self.gpu.command(value),
                (0x1f80_1814, 4) => return self.gpu.control(value),
                (0x1f80_1820 | 0x1f80_1824, 4) => {
                    if physical == 0x1f80_1820 {
                        self.mdec.write(value);
                    } else {
                        self.mdec.control(value);
                    }
                    if self.dma.run_mdec(&mut self.ram, &mut self.mdec)? {
                        self.irq_status |= 1 << 3;
                    }
                    return Ok(());
                }
                _ => {}
            }
        }
        let offset = Self::scratch_offset(address, width)?.ok_or_else(|| {
            if address as usize & (width - 1) != 0 { Error::UnalignedAddress(address) }
            else { Error::UnmappedAddress(address) }
        })?;
        self.scratchpad[offset..offset + width].copy_from_slice(&value.to_le_bytes()[..width]);
        Ok(())
    }

    #[inline]
    fn read(&mut self, address: u32, width: usize) -> Result<u32, Error> {
        if Self::is_ram(address) {
            return Ok(read_le(&self.ram, Self::ram_offset(address, width)?, width));
        }
        self.read_mapped(address, width)
    }

    #[inline(never)]
    fn read_mapped(&mut self, address: u32, width: usize) -> Result<u32, Error> {
        if address == 0xfffe_0130 && width == 4 {
            return Ok(self.cache_control);
        }
        if let Some(physical) = Self::io_address(address) {
            match (physical, width) {
                (0x1f80_1000..=0x1f80_1020, 4) if physical & 3 == 0 => {
                    return Ok(self.memory_control[((physical - 0x1f80_1000) / 4) as usize]);
                }
                (0x1f80_1040..=0x1f80_104e, _) => {
                    return self.joy.read(physical - 0x1f80_1040, width)
                        .ok_or(Error::UnmappedAddress(address));
                }
                (0x1f80_1060, 4) => return Ok(self.ram_size_control),
                (0x1f80_1070, 2 | 4) => return Ok(u32::from(self.irq_status)),
                (0x1f80_1074, 2 | 4) => return Ok(u32::from(self.irq_mask)),
                (0x1f80_10f4..=0x1f80_10f7, 1 | 2) => {
                    let value = self.dma.read(0x74).unwrap() >> ((physical & 3) * 8);
                    return Ok(value & (u32::MAX >> (32 - width * 8)));
                }
                (0x1f80_1080..=0x1f80_10f4, 4) => {
                    return self.dma.read(physical - 0x1f80_1080)
                        .ok_or(Error::UnmappedAddress(address));
                }
                (0x1f80_1100..=0x1f80_1128, 2 | 4) => {
                    return self.timers.read(physical - 0x1f80_1100)
                        .map(u32::from).ok_or(Error::UnmappedAddress(address));
                }
                (0x1f80_1800..=0x1f80_1803, 1) => {
                    return Ok(u32::from(self.cdrom.read(physical - 0x1f80_1800)));
                }
                (0x1f80_1810, 4) => return Ok(self.gpu.read_data()),
                (0x1f80_1814, 4) => return Ok(self.gpu.status(&self.timers)),
                (0x1f80_1820, 4) => return Ok(self.mdec.read(false)),
                (0x1f80_1824, 4) => return Ok(self.mdec.status()),
                (0x1f80_1c00..=0x1f80_1e5e, 2 | 4) if physical as usize & (width - 1) == 0 => {
                    let offset = (physical - 0x1f80_1c00) as usize;
                    let low = u32::from(self.spu.read(offset));
                    let high = if width == 4 { u32::from(self.spu.read(offset + 2)) } else { 0 };
                    return Ok(low | high << 16);
                }
                (0x1f80_2080..=0x1f80_2083, 1 | 2 | 4) if physical as usize & (width - 1) == 0 => {
                    return Ok(u32::MAX >> (32 - width * 8));
                }
                _ => {}
            }
        }
        if let Some(offset) = Self::bios_offset(address, width)? {
            let bios = self.bios.as_ref().ok_or(Error::UnmappedAddress(address))?;
            return Ok(read_le(bios, offset, width));
        }
        if let Some(offset) = Self::scratch_offset(address, width)? {
            return Ok(read_le(&self.scratchpad, offset, width));
        }
        if address as usize & (width - 1) != 0 {
            Err(Error::UnalignedAddress(address))
        } else {
            Err(Error::UnmappedAddress(address))
        }
    }

    fn io_address(address: u32) -> Option<u32> {
        match address {
            0x1f80_1000..=0x1f80_2fff |
            0x9f80_1000..=0x9f80_2fff |
            0xbf80_1000..=0xbf80_2fff => Some(address & 0x1fff_ffff),
            _ => None,
        }
    }

    fn bios_offset(address: u32, width: usize) -> Result<Option<usize>, Error> {
        match address {
            0x1fc0_0000..=0x1fc7_ffff |
            0x9fc0_0000..=0x9fc7_ffff |
            0xbfc0_0000..=0xbfc7_ffff => {
                if address as usize & (width - 1) != 0 {
                    return Err(Error::UnalignedAddress(address));
                }
                Ok(Some(address as usize & (BIOS_SIZE - 1)))
            }
            _ => Ok(None),
        }
    }

    fn scratch_offset(address: u32, width: usize) -> Result<Option<usize>, Error> {
        match address {
            0x1f80_0000..=0x1f80_03ff | 0x9f80_0000..=0x9f80_03ff => {
                if address as usize & (width - 1) != 0 {
                    return Err(Error::UnalignedAddress(address));
                }
                Ok(Some(address as usize & 0x3ff))
            }
            _ => Ok(None),
        }
    }

    #[inline]
    fn is_ram(address: u32) -> bool {
        address & 0x7f80_0000 == 0 || address & 0xff80_0000 == 0xa000_0000
    }

    #[inline]
    fn ram_index(address: u32) -> usize {
        address as usize & (RAM_SIZE - 1)
    }

    #[inline]
    fn ram_offset(address: u32, width: usize) -> Result<usize, Error> {
        if address as usize & (width - 1) != 0 {
            return Err(Error::UnalignedAddress(address));
        }
        if !Self::is_ram(address) {
            return Err(Error::UnmappedAddress(address));
        }
        Ok(Self::ram_index(address))
    }
}

#[inline]
fn read_le(memory: &[u8], offset: usize, width: usize) -> u32 {
    match width {
        1 => u32::from(memory[offset]),
        2 => u32::from(u16::from_le_bytes(memory[offset..offset + 2].try_into().unwrap())),
        4 => u32::from_le_bytes(memory[offset..offset + 4].try_into().unwrap()),
        _ => unreachable!("CPU memory access width"),
    }
}

#[cfg(test)]
mod gpu_tests {
    use super::*;

    #[test]
    fn reads_vram_through_gpuread_and_dma2() {
        const GP0: u32 = 0x1f80_1810;
        const GP1: u32 = 0x1f80_1814;
        const READY: u32 = (1 << 25) | (1 << 27);
        let mut ps1 = Ps1::new(0);
        let position = 0x01ff_03ff;
        let size = 0x0001_0003;

        for word in [0xa000_0000, position, size, 0x2222_1111, 0xffff_3333] {
            ps1.store(GP0, 4, word).unwrap();
        }
        ps1.store(GP1, 4, 0x0400_0003).unwrap();
        assert_eq!(ps1.read(GP1, 4).unwrap() & READY, 0);
        for word in [0xc000_0000, position, size] {
            ps1.store(GP0, 4, word).unwrap();
        }
        assert_eq!(ps1.read(GP1, 4).unwrap() & READY, READY);
        assert_eq!(ps1.read(GP0, 4).unwrap(), 0x2222_1111);
        assert_eq!(ps1.read(GP1, 4).unwrap() & READY, READY);
        assert_eq!(ps1.read(GP0, 4).unwrap(), 0x0000_3333);
        assert_eq!(ps1.read(GP1, 4).unwrap() & READY, 0);

        for word in [0xc000_0000, position, size] {
            ps1.store(GP0, 4, word).unwrap();
        }
        ps1.store(0x1f80_10f0, 4, 1 << 11).unwrap();
        ps1.store(0x1f80_10a0, 4, 0x0100).unwrap();
        ps1.store(0x1f80_10a4, 4, 0x0001_0002).unwrap();
        ps1.store(0x1f80_10a8, 4, 0x0100_0200).unwrap();
        assert_eq!(ps1.read(0x0100, 4).unwrap(), 0x2222_1111);
        assert_eq!(ps1.read(0x0104, 4).unwrap(), 0x0000_3333);
        assert_eq!(ps1.read(GP1, 4).unwrap() & READY, 0);

        for word in [0xc100_0000, position, size] {
            ps1.store(GP0, 4, word).unwrap();
        }
        assert_eq!(ps1.read(GP1, 4).unwrap() & READY, READY);
        ps1.store(GP1, 4, 0x0100_0000).unwrap();
        assert_eq!(ps1.read(GP1, 4).unwrap() & READY, 0);
        ps1.store(GP1, 4, 0x1000_0007).unwrap();
        assert_eq!(ps1.read(GP0, 4).unwrap(), 2);
    }

    #[test]
    fn gpu_copy_wraps_vram_coordinates_and_respects_mask_bits() {
        let mut gpu = Gpu::new();
        for word in [0xa000_0000, 1023, 0x0001_0002, 0x2222_1111] {
            gpu.command(word).unwrap();
        }
        for word in [0xa000_0000, 16, 0x0001_0002, 0x0000_8abc, 0xe600_0003] {
            gpu.command(word).unwrap();
        }
        for word in [0x8000_0000, 1023, 16, 0x0001_0002, 0xc000_0000, 16, 0x0001_0002] {
            gpu.command(word).unwrap();
        }
        assert_eq!(gpu.read_data(), 0xa222_8abc);
    }
}

#[cfg(test)]
mod mdec_tests {
    use super::*;

    #[test]
    fn mdec_dma_decodes_an_rgb24_macroblock_and_signals_completion() {
        let mut ps1 = Ps1::new(0);
        ps1.store(0x1f80_1824, 4, 0x6000_0000).unwrap();
        ps1.store(0x1f80_1820, 4, 0x3000_0006).unwrap();
        ps1.store(0x1f80_10f0, 4, 0x88).unwrap();
        ps1.store(0x1f80_10f6, 1, 0x82).unwrap();

        for address in (0x100..0x118).step_by(4) {
            ps1.store(address, 4, 0xfe00_0000).unwrap();
        }

        ps1.store(0x1f80_1090, 4, 0x400).unwrap();
        ps1.store(0x1f80_1094, 4, 0x0006_0020).unwrap();
        ps1.store(0x1f80_1098, 4, 0x0100_0200).unwrap();
        assert_ne!(ps1.read(0x1f80_1098, 4).unwrap() & (1 << 24), 0);

        ps1.store(0x1f80_1080, 4, 0x100).unwrap();
        ps1.store(0x1f80_1084, 4, 0x0001_0006).unwrap();
        ps1.store(0x1f80_1088, 4, 0x0100_0201).unwrap();
        assert_eq!(ps1.read(0x1f80_1098, 4).unwrap() & (1 << 24), 0);
        assert_eq!(&ps1.ram[0x400..0x700], &[0x80; 768]);
        assert_eq!(ps1.read(0x1f80_10f7, 1).unwrap() & 0x82, 0x82);

        ps1.store(0x1f80_10f7, 1, 0x02).unwrap();
        assert_eq!(ps1.read(0x1f80_10f7, 1).unwrap() & 0x82, 0);
        assert_eq!(ps1.read(0x1f80_10f6, 1).unwrap(), 0x82);
    }
}
