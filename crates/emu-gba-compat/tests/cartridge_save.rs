//! Run with EMU_GBA_MGBA_CORE set to a local mGBA Libretro module.
use std::{env, fs, path::PathBuf};

use emu_core::EmulatorCore;
use emu_gba_compat::Mgba;

#[test]
#[ignore = "requires a local mGBA Libretro module"]
fn cartridge_save_survives_reopening() {
    let library = PathBuf::from(env::var_os("EMU_GBA_MGBA_CORE").unwrap());
    let directory = tempfile::tempdir().unwrap();
    let mut rom = [0; 256];
    rom[..4].copy_from_slice(&0xea00_002eu32.to_le_bytes());
    rom[0xb2] = 0x96;
    // Increment the first SRAM byte on boot, then wait in an infinite loop.
    let program = [
        0xe59f_0010u32, // ldr r0, [pc, #16]
        0xe5d0_1000, // ldrb r1, [r0]
        0xe281_1001, // add r1, r1, #1
        0xe5c0_1000, // strb r1, [r0]
        0xeaff_fffe, // b .
        0,
        0x0e00_0000, // SRAM address
    ];
    for (bytes, instruction) in rom[0xc0..].chunks_exact_mut(4).zip(program) {
        bytes.copy_from_slice(&instruction.to_le_bytes());
    }

    let mut gba = Mgba::open(&library, Some(directory.path().to_owned())).unwrap();
    gba.load_rom(&rom).unwrap();
    for _ in 0..60 {
        gba.step_frame();
        gba.take_audio_samples();
    }
    assert_eq!(gba.runtime_error(), None);
    let save = fs::read_dir(directory.path()).unwrap().next().unwrap().unwrap().path();
    let first = fs::read(&save).unwrap()[0];
    let state = gba.save_state().unwrap();
    drop(gba);

    let mut gba = Mgba::open(&library, Some(directory.path().to_owned())).unwrap();
    gba.load_rom(&rom).unwrap();
    gba.step_frame();
    gba.load_state(&state).unwrap();
    drop(gba);

    assert_eq!(fs::read(save).unwrap()[0], first.wrapping_add(1));
}
