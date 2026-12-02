//! Read data from a single-track PlayStation disc image.

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;

const RAW_SECTOR: usize = 2352;
const DATA_SECTOR: usize = 2048;

pub struct Disc {
    image: File,
    sectors: u64,
    mode: u8,
}

struct DirectoryEntry {
    lba: u32,
    size: u32,
    directory: bool,
}

impl Disc {
    pub fn open(path: &Path) -> io::Result<Self> {
        let is_cue = path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("cue"));
        let (image, declared_mode) = if is_cue {
            let cue = std::fs::read_to_string(path)?;
            let mut file = None;
            let mut mode = None;
            let mut index = false;
            for line in cue.lines().map(str::trim).filter(|line| !line.is_empty()) {
                let (command, value) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
                let value = value.trim_start();
                match command.to_ascii_uppercase().as_str() {
                    "FILE" if file.is_none() => {
                        let (name, kind) = if let Some(quoted) = value.strip_prefix('"') {
                            quoted.split_once('"').ok_or_else(|| invalid("FILE inválido no CUE"))?
                        } else {
                            value.split_once(char::is_whitespace)
                                .ok_or_else(|| invalid("FILE inválido no CUE"))?
                        };
                        if name.is_empty() || !kind.trim().eq_ignore_ascii_case("BINARY") {
                            return Err(invalid("O CUE precisa referenciar um arquivo BINARY"));
                        }
                        file = Some(name);
                    }
                    "TRACK" if mode.is_none() => {
                        mode = match value.to_ascii_uppercase().split_whitespace().collect::<Vec<_>>().as_slice() {
                            ["01", "MODE1/2352"] => Some(1),
                            ["01", "MODE2/2352"] => Some(2),
                            _ => return Err(invalid("Faixa de dados do CUE não suportada")),
                        };
                    }
                    "INDEX" if !index && value.split_whitespace().eq(["01", "00:00:00"]) => index = true,
                    "REM" | "TITLE" | "PERFORMER" | "CATALOG" => {}
                    _ => return Err(invalid("Apenas CUE de faixa única iniciando em 00:00:00 é suportado")),
                }
            }
            if !index || mode.is_none() {
                return Err(invalid("TRACK ou INDEX ausente no CUE"));
            }
            let name = file.ok_or_else(|| invalid("FILE ausente no CUE"))?;
            (path.with_file_name(name), mode)
        } else {
            (path.to_owned(), None)
        };

        let mut image = File::open(image)?;
        let size = image.metadata()?.len();
        if size == 0 || size % RAW_SECTOR as u64 != 0 {
            return Err(invalid("A imagem não contém setores brutos de 2352 bytes"));
        }
        let mut header = [0; 16];
        image.read_exact(&mut header)?;
        if header[..12] != [0, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 0]
            || !matches!(header[15], 1 | 2)
            || declared_mode.is_some_and(|mode| mode != header[15])
        {
            return Err(invalid("Modo da imagem de CD inválido ou incompatível com o CUE"));
        }

        Ok(Self { image, sectors: size / RAW_SECTOR as u64, mode: header[15] })
    }

    pub(crate) fn sector_count(&self) -> u32 {
        self.sectors.min(u64::from(u32::MAX)) as u32
    }

    pub(crate) fn license_region(&mut self) -> Option<u8> {
        let license = self.read_data_sector(4).ok()?;
        // The license banner can include padding inside words (e.g. "Amer  ica").
        let banner: String = license[..128].iter()
            .filter(|byte| byte.is_ascii_alphabetic())
            .map(|byte| char::from(byte.to_ascii_lowercase()))
            .collect();
        let region = banner.split_once("licensedbysonycomputerentertainment")?.1;
        if region.starts_with("america") { Some(b'A') }
        else if region.starts_with("europe") { Some(b'E') }
        else if region.starts_with("japan") || region.starts_with("inc") { Some(b'I') }
        else { None }
    }

    pub(crate) fn read_raw_sector(&mut self, lba: u32) -> io::Result<[u8; RAW_SECTOR]> {
        if u64::from(lba) >= self.sectors {
            return Err(invalid("Setor fora da imagem"));
        }
        let mut sector = [0; RAW_SECTOR];
        self.image.seek(SeekFrom::Start(u64::from(lba) * RAW_SECTOR as u64))?;
        self.image.read_exact(&mut sector)?;
        Ok(sector)
    }

    pub fn read_data_sector(&mut self, lba: u32) -> io::Result<[u8; DATA_SECTOR]> {
        let sector = self.read_raw_sector(lba)?;
        let start = match (self.mode, sector[15]) {
            (1, 1) => 16,
            (2, 2) if sector[18] & 0x20 == 0 => 24,
            _ => return Err(invalid("Setor não contém dados de 2048 bytes")),
        };
        Ok(sector[start..start + DATA_SECTOR].try_into().unwrap())
    }

    pub fn boot_executable(&mut self) -> io::Result<Vec<u8>> {
        let root = self.root_directory()?;
        let config = match self.find_entry(&root, "SYSTEM.CNF") {
            Ok(file) if !file.directory => self.read_entry(&file, 64 * 1024)?,
            Ok(_) => return Err(invalid("SYSTEM.CNF aponta para uma pasta")),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Vec::new(),
            Err(error) => return Err(error),
        };
        let fallback = "PSX.EXE";
        let boot = std::str::from_utf8(&config).map_err(|_| invalid("SYSTEM.CNF não é texto"))?
            .lines()
            .filter_map(|line| line.split_once('='))
            .find(|(key, _)| key.trim().eq_ignore_ascii_case("BOOT"))
            .map_or(fallback, |(_, value)| value.trim());
        let relative = if let Some((device, rest)) = boot.split_once(':') {
            if !device.eq_ignore_ascii_case("cdrom") {
                return Err(invalid("Dispositivo de boot do disco não suportado"));
            }
            rest
        } else {
            boot
        };
        let mut entry = root;
        for component in relative.split(['\\', '/']).filter(|part| !part.is_empty()) {
            entry = self.find_entry(&entry, component)?;
        }
        if entry.directory {
            return Err(invalid("O caminho de boot aponta para uma pasta"));
        }
        self.read_entry(&entry, 2 * 1024 * 1024 + 0x800)
    }

    fn root_directory(&mut self) -> io::Result<DirectoryEntry> {
        for lba in 16..self.sectors.min(80) as u32 {
            let descriptor = self.read_data_sector(lba)?;
            if &descriptor[1..7] != b"CD001\x01" {
                break;
            }
            match descriptor[0] {
                1 => {
                    if u16::from_le_bytes([descriptor[128], descriptor[129]]) != DATA_SECTOR as u16 {
                        return Err(invalid("Tamanho de bloco ISO 9660 não suportado"));
                    }
                    let length = usize::from(descriptor[156]);
                    return parse_entry(&descriptor[156..156 + length]).map(|(entry, _)| entry);
                }
                255 => break,
                _ => {}
            }
        }
        Err(invalid("Descritor primário ISO 9660 ausente"))
    }

    fn find_entry(&mut self, dir: &DirectoryEntry, name: &str) -> io::Result<DirectoryEntry> {
        if !dir.directory {
            return Err(invalid("Componente do caminho não é uma pasta"));
        }
        let bytes = self.read_entry(dir, 2 * 1024 * 1024)?;
        let name = name.split(';').next().unwrap_or(name);
        for sector in bytes.chunks(DATA_SECTOR) {
            let mut offset = 0;
            while offset < sector.len() && sector[offset] != 0 {
                let length = usize::from(sector[offset]);
                let record = sector.get(offset..offset + length)
                    .ok_or_else(|| invalid("Registro ISO 9660 atravessa o setor"))?;
                let (entry, identifier) = parse_entry(record)?;
                let identifier = identifier.split(|byte| *byte == b';').next().unwrap_or(identifier);
                if identifier.eq_ignore_ascii_case(name.as_bytes()) {
                    return Ok(entry);
                }
                offset += length;
            }
        }
        Err(io::Error::new(io::ErrorKind::NotFound, format!("{name} não encontrado no disco")))
    }

    fn read_entry(&mut self, entry: &DirectoryEntry, limit: usize) -> io::Result<Vec<u8>> {
        let size = entry.size as usize;
        if size > limit {
            return Err(invalid("Arquivo do disco excede o limite suportado"));
        }
        let mut data = Vec::with_capacity(size);
        while data.len() < size {
            let lba = entry.lba.checked_add((data.len() / DATA_SECTOR) as u32)
                .ok_or_else(|| invalid("Endereço do arquivo excede a imagem"))?;
            let sector = self.read_data_sector(lba)?;
            data.extend_from_slice(&sector[..(size - data.len()).min(DATA_SECTOR)]);
        }
        Ok(data)
    }
}

fn parse_entry(record: &[u8]) -> io::Result<(DirectoryEntry, &[u8])> {
    if record.len() < 34 || record[1] != 0 || record[25] & 0x80 != 0
        || record[26] != 0 || record[27] != 0
    {
        return Err(invalid("Registro ISO 9660 inválido ou não suportado"));
    }
    let name = record.get(33..33 + usize::from(record[32]))
        .ok_or_else(|| invalid("Nome de arquivo ISO 9660 inválido"))?;
    let lba = u32::from_le_bytes(record[2..6].try_into().unwrap());
    let size = u32::from_le_bytes(record[10..14].try_into().unwrap());
    Ok((DirectoryEntry { lba, size, directory: record[25] & 2 != 0 }, name))
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}
