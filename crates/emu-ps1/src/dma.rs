use crate::{CdRom, Error, Gpu, Mdec, Spu, RAM_SIZE};
use std::collections::HashSet;

const BUSY: u32 = 1 << 24;
const TRIGGER: u32 = 1 << 28;
const RAM_MASK: u32 = RAM_SIZE as u32 - 4;

#[derive(Clone, Copy, Default)]
struct Channel {
    base: u32,
    block: u32,
    control: u32,
}

pub(crate) struct Dma {
    channels: [Channel; 7],
    priority: u32,
    interrupt: u32,
}

impl Dma {
    pub fn new() -> Self {
        Self {
            channels: [Channel::default(); 7],
            priority: 0x0765_4321,
            interrupt: 0,
        }
    }

    pub fn irq(&self) -> bool {
        let force = self.interrupt & (1 << 15) != 0;
        let master = self.interrupt & (1 << 23) != 0;
        let enabled = (self.interrupt >> 16) & 0x7f;
        let pending = (self.interrupt >> 24) & 0x7f;
        force || (master && enabled & pending != 0)
    }

    pub fn read(&self, offset: u32) -> Option<u32> {
        match offset {
            0x70 => Some(self.priority),
            0x74 => Some(self.interrupt | (u32::from(self.irq()) << 31)),
            0..=0x68 => {
                let channel = self.channels[(offset >> 4) as usize];
                match offset & 15 {
                    0 => Some(channel.base),
                    4 => Some(channel.block),
                    8 => Some(channel.control),
                    _ => None,
                }
            }
            _ => None,
        }
    }

    pub fn write(
        &mut self,
        offset: u32,
        value: u32,
        ram: &mut [u8],
        gpu: &mut Gpu,
        cdrom: &mut CdRom,
        spu: &mut Spu,
        mdec: &mut Mdec,
    ) -> Result<bool, Error> {
        let pending = self.irq();
        match offset {
            0x70 => self.priority = value,
            0x74 => { self.write_interrupt(value, u32::MAX); }
            0..=0x68 => {
                let idx = (offset >> 4) as usize;
                let channel = &mut self.channels[idx];
                match offset & 15 {
                    0 => channel.base = value & 0x00ff_ffff,
                    4 => channel.block = value,
                    8 => channel.control = if idx == 6 {
                        (value & (BUSY | TRIGGER | (1 << 30))) | 2
                    } else {
                        value
                    },
                    _ => return Err(Error::UnmappedAddress(0x1f80_1080 + offset)),
                }
            }
            _ => return Err(Error::UnmappedAddress(0x1f80_1080 + offset)),
        }

        self.run_mdec(ram, mdec)?;
        // This implementation completes supported transfers synchronously.
        for idx in 2..self.channels.len() {
            let channel = self.channels[idx];
            let sync = (channel.control >> 9) & 3;
            let enabled = self.priority & (8 << (idx * 4)) != 0;
            let started = channel.control & BUSY != 0
                && (sync != 0 || channel.control & TRIGGER != 0);
            if !enabled || !started {
                continue;
            }
            let next_base = match (idx, sync, channel.control & 1) {
                (2, 2, 1) => Self::gpu_list(ram, gpu, channel.base)?,
                (2, 0 | 1, _) => Self::gpu_block(ram, gpu, channel, sync)?,
                (3, 0, 0) => Self::cdrom_block(ram, cdrom, channel)?,
                (4, 0 | 1, _) => Self::spu_block(ram, spu, channel, sync)?,
                (6, 0, 0) => Self::clear_ordering_table(ram, channel),
                _ => return Err(Error::UnsupportedDma { channel: idx, control: channel.control }),
            };
            self.channels[idx].base = next_base & 0x00ff_ffff;
            self.channels[idx].control &= !(BUSY | TRIGGER);
            self.interrupt |= 1 << (24 + idx);
        }
        Ok(!pending && self.irq())
    }

    pub fn write_interrupt(&mut self, value: u32, mask: u32) -> bool {
        let pending = self.irq();
        let config = mask & 0x00ff_803f;
        let acknowledge = value & mask & 0x7f00_0000;
        self.interrupt = (self.interrupt & !(config | acknowledge)) | (value & config);
        !pending && self.irq()
    }

    pub fn run_mdec(&mut self, ram: &mut [u8], mdec: &mut Mdec) -> Result<bool, Error> {
        let pending = self.irq();
        for index in 0..2 {
            let channel = self.channels[index];
            let sync = (channel.control >> 9) & 3;
            let enabled = self.priority & (8 << (index * 4)) != 0;
            let started = channel.control & BUSY != 0
                && (sync != 0 || channel.control & TRIGGER != 0);
            if !enabled || !started {
                continue;
            }
            let blocks = if sync == 1 { transfer_count(channel.block >> 16) } else { 1 };
            let count = u64::from(blocks) * u64::from(transfer_count(channel.block & 0xffff));
            let input = index == 0;
            if sync > 1 || (channel.control & 1 != 0) != input || count > (RAM_SIZE / 4) as u64 {
                return Err(Error::UnsupportedDma { channel: index, control: channel.control });
            }
            if (input && !mdec.dma_in_ready())
                || (!input && (!mdec.dma_out_ready() || count as usize > mdec.output_words()))
            {
                continue;
            }
            let mut address = channel.base;
            let step = if channel.control & 2 != 0 { (-4_i32) as u32 } else { 4 };
            for _ in 0..count {
                if input {
                    mdec.write(read_word(ram, address));
                } else {
                    let offset = (address & RAM_MASK) as usize;
                    ram[offset..offset + 4].copy_from_slice(&mdec.read(true).to_le_bytes());
                }
                address = address.wrapping_add(step);
            }
            self.channels[index].base = address & 0x00ff_ffff;
            self.channels[index].control &= !(BUSY | TRIGGER);
            self.interrupt |= 1 << (24 + index);
        }
        Ok(!pending && self.irq())
    }

    fn gpu_list(ram: &[u8], gpu: &mut Gpu, mut address: u32) -> Result<u32, Error> {
        let mut visited = HashSet::new();
        loop {
            if address & 0x0080_0000 != 0 {
                return Ok(address);
            }
            let offset = address & RAM_MASK;
            if !visited.insert(offset) {
                return Err(Error::DmaListLoop(address));
            }
            let header = read_word(ram, offset);
            for index in 1..=(header >> 24) {
                gpu.command(read_word(ram, offset + 4 * index))?;
            }
            address = header & 0x00ff_ffff;
        }
    }

    fn gpu_block(ram: &mut [u8], gpu: &mut Gpu, channel: Channel, sync: u32) -> Result<u32, Error> {
        let blocks = if sync == 1 { transfer_count(channel.block >> 16) } else { 1 };
        let count = u64::from(blocks) * u64::from(transfer_count(channel.block & 0xffff));
        // Guard against pathological register values in a synchronous transfer.
        if count > (RAM_SIZE / 4) as u64 {
            return Err(Error::UnsupportedDma { channel: 2, control: channel.control });
        }
        let mut address = channel.base;
        let step = if channel.control & 2 != 0 { (-4_i32) as u32 } else { 4 };
        for _ in 0..count {
            if channel.control & 1 != 0 {
                gpu.command(read_word(ram, address))?;
            } else {
                let offset = (address & RAM_MASK) as usize;
                ram[offset..offset + 4].copy_from_slice(&gpu.read_data().to_le_bytes());
            }
            address = address.wrapping_add(step);
        }
        Ok(address)
    }

    fn cdrom_block(ram: &mut [u8], cdrom: &mut CdRom, channel: Channel) -> Result<u32, Error> {
        let mut address = channel.base;
        let count = transfer_count(channel.block & 0xffff);
        if u32::try_from(cdrom.data_bytes()).unwrap_or(0) / 4 < count {
            return Err(Error::UnsupportedDma { channel: 3, control: channel.control });
        }
        let step = if channel.control & 2 != 0 { (-4_i32) as u32 } else { 4 };
        for _ in 0..count {
            let word = cdrom.take_word().expect("DMA word count already validated");
            let offset = (address & RAM_MASK) as usize;
            ram[offset..offset + 4].copy_from_slice(&word.to_le_bytes());
            address = address.wrapping_add(step);
        }
        Ok(address)
    }

    fn spu_block(ram: &mut [u8], spu: &mut Spu, channel: Channel, sync: u32) -> Result<u32, Error> {
        let blocks = if sync == 1 { transfer_count(channel.block >> 16) } else { 1 };
        let count = u64::from(blocks) * u64::from(transfer_count(channel.block & 0xffff));
        if count > (RAM_SIZE / 4) as u64 {
            return Err(Error::UnsupportedDma { channel: 4, control: channel.control });
        }
        let mut address = channel.base;
        let step = if channel.control & 2 != 0 { (-4_i32) as u32 } else { 4 };
        for _ in 0..count {
            if channel.control & 1 != 0 {
                spu.dma_write(read_word(ram, address));
            } else {
                let offset = (address & RAM_MASK) as usize;
                ram[offset..offset + 4].copy_from_slice(&spu.dma_read().to_le_bytes());
            }
            address = address.wrapping_add(step);
        }
        Ok(address)
    }

    fn clear_ordering_table(ram: &mut [u8], channel: Channel) -> u32 {
        let mut address = channel.base;
        let count = transfer_count(channel.block & 0xffff);
        for index in 0..count {
            let next = address.wrapping_sub(4);
            let link = if index + 1 == count { 0x00ff_ffff } else { next & RAM_MASK };
            let offset = (address & RAM_MASK) as usize;
            ram[offset..offset + 4].copy_from_slice(&link.to_le_bytes());
            address = next;
        }
        address
    }
}

fn transfer_count(value: u32) -> u32 {
    if value == 0 { 0x10000 } else { value }
}

fn read_word(ram: &[u8], address: u32) -> u32 {
    let offset = (address & RAM_MASK) as usize;
    u32::from_le_bytes(ram[offset..offset + 4].try_into().unwrap())
}
