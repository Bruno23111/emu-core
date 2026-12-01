use serde::{Deserialize, Serialize};

use crate::{Bus, Cpu, GameBoy};

#[derive(Serialize, Deserialize)]
struct Snapshot<C, B> {
    version: u32,
    rom_id: String,
    cpu: C,
    bus: B,
    #[serde(with = "hex_bytes")]
    cartridge_ram: Vec<u8>,
}

impl GameBoy {
    fn state_rom_id(&self) -> Result<String, String> {
        self.rom_id.map(|id| format!("{id:016x}"))
            .ok_or_else(|| "Abra uma ROM antes de usar estados salvos.".into())
    }

    pub(crate) fn encode_state(&self) -> Result<Vec<u8>, String> {
        let snapshot = Snapshot {
            version: 1,
            rom_id: self.state_rom_id()?,
            cpu: &self.cpu,
            bus: &self.bus,
            cartridge_ram: self.bus.cartridge().ram().to_vec(),
        };
        toml::to_string(&snapshot).map(String::into_bytes)
            .map_err(|err| format!("Falha ao codificar o estado Game Boy ({err})."))
    }

    pub(crate) fn restore_state(&mut self, bytes: &[u8]) -> Result<(), String> {
        let snapshot: Snapshot<Cpu, Bus> = std::str::from_utf8(bytes).ok()
            .and_then(|text| toml::from_str(text).ok())
            .ok_or_else(|| "O arquivo de estado está inválido ou incompleto.".to_string())?;
        if snapshot.version != 1 {
            return Err("Versão de estado salvo incompatível.".into());
        }
        if snapshot.rom_id != self.state_rom_id()? {
            return Err("Este estado pertence a outra ROM.".into());
        }
        if !snapshot.bus.valid_state()
            || snapshot.cartridge_ram.len() != self.bus.cartridge().ram().len()
            || snapshot.cpu.f & 0x0F != 0
        {
            return Err("O arquivo contém dados inválidos para o núcleo Game Boy.".into());
        }
        let mut bus = snapshot.bus;
        std::mem::swap(bus.cartridge_mut(), self.bus.cartridge_mut());
        bus.cartridge_mut().set_ram(snapshot.cartridge_ram);
        self.bus = bus;
        self.cpu = snapshot.cpu;
        Ok(())
    }
}

pub(crate) mod hex_bytes {
    use serde::{de::Error, Deserialize, Deserializer, Serializer};

    pub(crate) fn serialize<T: AsRef<[u8]>, S: Serializer>(
        bytes: &T, serializer: S,
    ) -> Result<S::Ok, S::Error> {
        const HEX: &[u8; 16] = b"0123456789abcdef";
        let bytes = bytes.as_ref();
        let mut encoded = String::with_capacity(bytes.len() * 2);
        for &byte in bytes {
            encoded.push(HEX[usize::from(byte >> 4)] as char);
            encoded.push(HEX[usize::from(byte & 15)] as char);
        }
        serializer.serialize_str(&encoded)
    }

    pub(crate) fn deserialize<'de, T: TryFrom<Vec<u8>>, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<T, D::Error> {
        let encoded = String::deserialize(deserializer)?;
        if encoded.len() % 2 != 0 { return Err(D::Error::custom("invalid hex length")); }
        let bytes = encoded.as_bytes().chunks_exact(2).map(|pair| {
            let high = char::from(pair[0]).to_digit(16).ok_or_else(|| D::Error::custom("invalid hex"))?;
            let low = char::from(pair[1]).to_digit(16).ok_or_else(|| D::Error::custom("invalid hex"))?;
            Ok(((high << 4) | low) as u8)
        }).collect::<Result<Vec<_>, D::Error>>()?;
        T::try_from(bytes).map_err(|_| D::Error::custom("invalid buffer length"))
    }
}
