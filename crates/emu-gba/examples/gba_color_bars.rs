use std::{env, fs, io};

fn main() -> io::Result<()> {
    let mut args = env::args_os().skip(1);
    let path = args.next().unwrap_or_else(|| "gba-color-bars.gba".into());
    let interactive = args.next().is_some_and(|option| option == "--interactive");
    fs::write(path, build_rom(interactive))
}

fn build_rom(interactive: bool) -> Vec<u8> {
    let mut rom = vec![0; 0xc0];

    // Branch from the cartridge entry point past the header.
    rom[..4].copy_from_slice(&0xea00_002eu32.to_le_bytes());
    rom[0xa0..0xac].copy_from_slice(b"COLOR BARS  ");
    rom[0xac..0xb0].copy_from_slice(b"BARS");
    rom[0xb2] = 0x96;
    rom[0xbd] = rom[0xa0..0xbd].iter().fold(0xe7u8, |sum, &byte| sum.wrapping_sub(byte));

    let mut code = Vec::<u32>::new();
    let mut literals = Vec::new();
    let load = |code: &mut Vec<u32>, literals: &mut Vec<(usize, u32)>, register: u32, value| {
        literals.push((code.len(), value));
        code.push(0xe59f_0000 | (register << 12)); // LDR from the literal pool
    };

    load(&mut code, &mut literals, 0, 0x0400_0000);
    load(&mut code, &mut literals, 1, 0x0403); // Mode 3, BG2 enabled
    code.push(0xe1c0_10b0); // STRH r1, [r0]
    load(&mut code, &mut literals, 0, 0x0600_0000);

    for (rows, color) in [(53, 0x001f), (54, 0x03e0), (53, 0x7c00)] {
        load(&mut code, &mut literals, 1, color);
        load(&mut code, &mut literals, 2, rows * 240);
        code.extend([
            0xe0c0_10b2, // STRH r1, [r0], #2
            0xe252_2001, // SUBS r2, r2, #1
            0x1aff_fffc, // BNE back to STRH
        ]);
    }
    if interactive {
        load(&mut code, &mut literals, 0, 0x0400_0130); // KEYINPUT
        load(&mut code, &mut literals, 1, 0x0400_0000); // DISPCNT
        load(&mut code, &mut literals, 2, 0x0403); // Show the bars
        load(&mut code, &mut literals, 3, 0x0080); // Forced blank (white)
        code.extend([
            0xe1d0_40b0, // LDRH r4, [r0]
            0xe254_4fff, // SUBS r4, r4, #0x3fc
            0xe254_4003, // SUBS r4, r4, #3
            0x01c1_20b0, // STRHEQ r2, [r1] when all buttons are released
            0x11c1_30b0, // STRHNE r3, [r1] while any button is held
            0xeaff_fff9, // B back to LDRH
        ]);
    } else {
        code.push(0xeaff_fffe); // B to self
    }

    for (index, literal) in literals {
        let offset = (code.len() - index - 2) * 4;
        code[index] |= offset as u32;
        code.push(literal);
    }
    for instruction in code {
        rom.extend_from_slice(&instruction.to_le_bytes());
    }
    rom
}

#[cfg(test)]
mod tests {
    use super::*;
    use emu_core::{EmulatorCore, JoypadState};
    use emu_gba::GameBoyAdvance;

    #[test]
    fn interactive_rom_reacts_to_button_press_and_release() {
        let mut core = GameBoyAdvance::default();
        core.load_rom(&build_rom(true)).unwrap();
        core.step_frame();
        let bars = core.framebuffer_rgba().to_vec();
        assert_eq!(&bars[..4], &[255, 0, 0, 255]);

        core.set_joypad(JoypadState { a: true, ..JoypadState::default() });
        core.step_frame();
        assert!(core.framebuffer_rgba().iter().all(|&byte| byte == 255));

        core.set_joypad(JoypadState::default());
        core.step_frame();
        assert_eq!(core.framebuffer_rgba(), bars);
        assert_eq!(core.runtime_error(), None);
    }
}
