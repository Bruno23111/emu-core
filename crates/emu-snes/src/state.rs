use serde::{Deserialize, Serialize};

use crate::{ppu::MASTER_CYCLES_PER_SCANLINE, Bus, Cpu, Snes};

const VERSION: u32 = 1;

#[derive(Serialize, Deserialize)]
struct Snapshot<C, B> {
    version: u32,
    rom_id: String,
    frame_cycle_remainder: u32,
    cpu: C,
    bus: B,
    #[serde(with = "hex_bytes")]
    sram: Vec<u8>,
}

impl Snes {
    fn state_rom_id(&self) -> Result<String, String> {
        self.rom_id
            .map(|id| format!("{id:016x}"))
            .ok_or_else(|| "Abra uma ROM antes de usar estados salvos.".into())
    }

    pub(crate) fn encode_state(&self) -> Result<Vec<u8>, String> {
        let snapshot = Snapshot {
            version: VERSION,
            rom_id: self.state_rom_id()?,
            frame_cycle_remainder: self.frame_cycle_remainder,
            cpu: &self.cpu,
            bus: &self.bus,
            sram: self.bus.cartridge.sram().to_vec(),
        };
        toml::to_string(&snapshot)
            .map(String::into_bytes)
            .map_err(|err| format!("Falha ao codificar o estado SNES ({err})."))
    }

    pub(crate) fn restore_state(&mut self, bytes: &[u8]) -> Result<(), String> {
        let rom_id = self.state_rom_id()?;
        let snapshot: Snapshot<Cpu, Bus> = std::str::from_utf8(bytes)
            .ok()
            .and_then(|text| toml::from_str(text).ok())
            .ok_or_else(|| "O arquivo de estado está inválido ou incompleto.".to_string())?;
        if snapshot.version != VERSION {
            return Err("Versão de estado salvo incompatível.".into());
        }
        if snapshot.rom_id != rom_id {
            return Err("Este estado pertence a outra ROM.".into());
        }
        if !snapshot.bus.valid_state()
            || snapshot.frame_cycle_remainder >= MASTER_CYCLES_PER_SCANLINE
            || snapshot.sram.len() != self.bus.cartridge.sram().len()
        {
            return Err("O arquivo contém dados inválidos para o núcleo SNES.".into());
        }

        let mut bus = snapshot.bus;
        std::mem::swap(&mut bus.cartridge, &mut self.bus.cartridge);
        bus.cartridge.sram_mut().copy_from_slice(&snapshot.sram);
        self.bus = bus;
        self.cpu = snapshot.cpu;
        self.frame_cycle_remainder = snapshot.frame_cycle_remainder;
        Ok(())
    }
}

pub(crate) mod hex_bytes {
    use serde::{de::Error, Deserialize, Deserializer, Serializer};

    pub(crate) fn serialize<T: AsRef<[u8]>, S: Serializer>(
        bytes: &T,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        const HEX: &[u8; 16] = b"0123456789abcdef";
        let bytes = bytes.as_ref();
        let mut encoded = String::with_capacity(bytes.len() * 2);
        for &byte in bytes {
            encoded.push(HEX[usize::from(byte >> 4)] as char);
            encoded.push(HEX[usize::from(byte & 0x0F)] as char);
        }
        serializer.serialize_str(&encoded)
    }

    pub(crate) fn deserialize<'de, T: TryFrom<Vec<u8>>, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<T, D::Error> {
        let encoded = String::deserialize(deserializer)?;
        if encoded.len() % 2 != 0 {
            return Err(D::Error::custom("invalid hex length"));
        }
        let mut bytes = Vec::with_capacity(encoded.len() / 2);
        for pair in encoded.as_bytes().chunks_exact(2) {
            let high = char::from(pair[0]).to_digit(16);
            let low = char::from(pair[1]).to_digit(16);
            let (Some(high), Some(low)) = (high, low) else {
                return Err(D::Error::custom("invalid hex byte"));
            };
            bytes.push(((high << 4) | low) as u8);
        }
        T::try_from(bytes).map_err(|_| D::Error::custom("invalid buffer length"))
    }
}
