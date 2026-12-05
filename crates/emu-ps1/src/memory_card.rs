use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

const SECTOR_SIZE: usize = 128;
const SECTOR_COUNT: usize = 1024;
const IMAGE_SIZE: usize = SECTOR_SIZE * SECTOR_COUNT;
static TEMP_SEQUENCE: AtomicU64 = AtomicU64::new(0);

pub(crate) struct MemoryCard {
    path: PathBuf,
    directory: PathBuf,
    _lock: File,
    image: Vec<u8>,
    fresh: bool,
    command: u8,
    position: usize,
    address: [u8; 2],
    previous: u8,
    data: [u8; SECTOR_SIZE],
    checksum: u8,
    error: Option<String>,
}

impl MemoryCard {
    pub fn open(path: &Path) -> io::Result<Self> {
        let directory = path
            .parent()
            .filter(|path| !path.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        fs::create_dir_all(directory)?;
        let mut lock_path = path.as_os_str().to_owned();
        lock_path.push(".lock");
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(lock_path)?;
        lock.try_lock().map_err(|error| match error {
            std::fs::TryLockError::WouldBlock => {
                io::Error::new(io::ErrorKind::WouldBlock, "Memory Card em uso por outra sessão")
            }
            std::fs::TryLockError::Error(error) => error,
        })?;

        let (image, created) = match fs::read(path) {
            Ok(image) if image.len() == IMAGE_SIZE => (image, false),
            Ok(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "A imagem do Memory Card deve ter 128 KiB",
                ));
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => (formatted_image(), true),
            Err(error) => return Err(error),
        };
        let card = Self {
            path: path.to_owned(),
            directory: directory.to_owned(),
            _lock: lock,
            image,
            fresh: true,
            command: 0,
            position: 0,
            address: [0; 2],
            previous: 0,
            data: [0; SECTOR_SIZE],
            checksum: 0,
            error: None,
        };
        if created {
            card.persist()?;
        }
        Ok(card)
    }

    fn persist(&self) -> io::Result<()> {
        // Keep the replacement on the same filesystem as the card image.
        let (path, mut file) = loop {
            let sequence = TEMP_SEQUENCE.fetch_add(1, Ordering::Relaxed);
            let path = self.directory.join(format!(".ps1-card-{}-{sequence}.tmp", std::process::id()));
            match File::create_new(&path) {
                Ok(file) => break (path, file),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(error),
            }
        };
        let written = file.write_all(&self.image).and_then(|()| file.sync_all());
        drop(file);
        let result = written.and_then(|()| fs::rename(&path, &self.path));
        if result.is_err() {
            let _ = fs::remove_file(path);
        }
        result
    }

    pub fn select(&mut self) {
        self.position = 0;
        self.previous = 0;
    }

    pub fn take_error(&mut self) -> Option<String> {
        self.error.take()
    }

    /// Returns the serial reply and whether the card will acknowledge this byte.
    pub fn exchange(&mut self, byte: u8) -> (u8, bool) {
        let position = self.position;
        self.position += 1;
        let reply = match position {
            0 => {
                self.command = byte;
                if !matches!(byte, 0x52 | 0x53 | 0x57) {
                    return (0xff, false);
                }
                (u8::from(self.fresh) << 3, true)
            }
            1 => (0x5a, true),
            2 => (0x5d, true),
            _ if self.command == 0x53 => {
                let id = [0x5c, 0x5d, 0x04, 0x00, 0x00, 0x80];
                (id[position - 3], position < 8)
            }
            3 | 4 => {
                self.address[position - 3] = byte;
                (self.previous, true)
            }
            _ => {
                let sector = usize::from(u16::from_be_bytes(self.address));
                if self.command == 0x52 {
                    self.read_sector(position - 5, sector)
                } else {
                    self.write_sector(position - 5, sector, byte)
                }
            }
        };
        // The byte before the address is a dummy sent by the console.
        self.previous = if position == 2 { 0 } else { byte };
        reply
    }

    fn read_sector(&self, position: usize, sector: usize) -> (u8, bool) {
        match position {
            0 => (0x5c, true),
            1 => (0x5d, true),
            2 | 3 if sector >= SECTOR_COUNT => (0xff, position == 2),
            2 | 3 => (self.address[position - 2], true),
            4..=131 => (self.image[sector * SECTOR_SIZE + position - 4], true),
            132 => {
                let start = sector * SECTOR_SIZE;
                let data = &self.image[start..start + SECTOR_SIZE];
                (xor(data) ^ xor(&self.address), true)
            }
            _ => (0x47, false),
        }
    }

    fn write_sector(&mut self, position: usize, sector: usize, byte: u8) -> (u8, bool) {
        match position {
            0..=127 => {
                self.data[position] = byte;
                (self.previous, true)
            }
            128 => {
                self.checksum = byte;
                (self.previous, true)
            }
            129 => (0x5c, true),
            130 => (0x5d, true),
            _ => (self.commit_sector(sector), false),
        }
    }

    fn commit_sector(&mut self, sector: usize) -> u8 {
        if sector >= SECTOR_COUNT {
            return 0xff;
        }
        if self.checksum != xor(&self.address) ^ xor(&self.data) {
            return 0x4e;
        }
        let start = sector * SECTOR_SIZE;
        let end = start + SECTOR_SIZE;
        let mut previous = [0; SECTOR_SIZE];
        previous.copy_from_slice(&self.image[start..end]);
        if previous != self.data {
            self.image[start..end].copy_from_slice(&self.data);
            if let Err(error) = self.persist() {
                self.image[start..end].copy_from_slice(&previous);
                self.error = Some(format!("Falha ao gravar {}: {error}", self.path.display()));
                return 0xff;
            }
        }
        self.fresh = false;
        0x47
    }
}

fn xor(bytes: &[u8]) -> u8 {
    bytes.iter().fold(0, |checksum, byte| checksum ^ byte)
}

fn formatted_image() -> Vec<u8> {
    let mut image = vec![0; IMAGE_SIZE];
    for (index, sector) in image.chunks_exact_mut(SECTOR_SIZE).take(64).enumerate() {
        match index {
            0 | 63 => sector[..2].copy_from_slice(b"MC"),
            1..=15 => {
                sector[0] = 0xa0;
                sector[8..10].fill(0xff);
            }
            16..=35 => sector[..4].fill(0xff),
            _ => sector.fill(0xff),
        }
        sector[SECTOR_SIZE - 1] = xor(&sector[..SECTOR_SIZE - 1]);
    }
    image
}
