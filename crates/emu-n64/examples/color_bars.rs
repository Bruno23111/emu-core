// Generates an original bare-metal test cartridge for the emulator's direct boot.
use std::{env, fs, io};

const ENTRY: u32 = 0x8000_0400;
const FRAMEBUFFER: u32 = 0x0010_0000;

fn immediate(opcode: u32, target: u32, source: u32, value: u16) -> u32 {
    (opcode << 26) | (source << 21) | (target << 16) | u32::from(value)
}

fn main() -> io::Result<()> {
    let path = env::args_os().nth(1).unwrap_or_else(|| "n64-color-bars.z64".into());
    let mut program = vec![immediate(0x0f, 8, 0, 0x8010)]; // t0 = framebuffer pointer

    // Four horizontal bands. Each store writes two identical RGBA5551 pixels.
    for color in [0xf801_u16, 0x07c1, 0x003f, 0xffff] {
        program.extend([
            immediate(0x0f, 9, 0, color),   // lui   t1, color
            immediate(0x0d, 9, 9, color),   // ori   t1, t1, color
            immediate(0x09, 10, 0, 9_600),  // addiu t2, zero, words per band
            immediate(0x2b, 9, 8, 0),       // sw    t1, 0(t0)
            immediate(0x09, 8, 8, 4),       // addiu t0, t0, 4
            immediate(0x09, 10, 10, 0xffff), // addiu t2, t2, -1
            immediate(0x05, 0, 10, 0xfffc), // bne   t2, zero, back to sw
            0,                              // branch delay slot
        ]);
    }

    program.extend([
        immediate(0x0f, 8, 0, 0xa440), // VI base
        immediate(0x0f, 9, 0, (FRAMEBUFFER >> 16) as u16),
        immediate(0x2b, 9, 8, 4),      // VI_ORIGIN
        immediate(0x09, 9, 0, 320),
        immediate(0x2b, 9, 8, 8),      // VI_WIDTH
        immediate(0x09, 9, 0, 2),
        immediate(0x2b, 9, 8, 0),      // VI_CTRL: 16-bit framebuffer
        immediate(0x04, 0, 0, 0xffff), // stay here
        0,
    ]);

    let mut rom = vec![0; 0x1000];
    rom[..4].copy_from_slice(&0x8037_1240_u32.to_be_bytes());
    rom[8..12].copy_from_slice(&ENTRY.to_be_bytes());
    let title = b"EMU-CORE COLOR BARS";
    rom[0x20..0x20 + title.len()].copy_from_slice(title);
    for instruction in program {
        rom.extend(instruction.to_be_bytes());
    }
    fs::write(&path, rom)?;
    println!("ROM de teste criada em {}", std::path::Path::new(&path).display());
    Ok(())
}