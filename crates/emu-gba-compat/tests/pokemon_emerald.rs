//! Run with EMU_GBA_MGBA_CORE and EMU_TEST_POKEMON_ROM set to local files.
use std::{env, fs, path::PathBuf};

use emu_core::{EmulatorCore, JoypadState};
use emu_gba_compat::Mgba;

#[test]
#[ignore = "requires a local Pokémon Emerald ROM and mGBA Libretro module"]
fn pokemon_emerald_reaches_menu() {
    let library = PathBuf::from(env::var_os("EMU_GBA_MGBA_CORE").unwrap());
    let rom = fs::read(env::var_os("EMU_TEST_POKEMON_ROM").unwrap()).unwrap();
    let mut gba = Mgba::open(&library, None).unwrap();
    gba.load_rom(&rom).unwrap();

    let advance = |gba: &mut Mgba, count| {
        for _ in 0..count {
            gba.step_frame();
            gba.take_audio_samples();
        }
    };
    let start = JoypadState { start: true, ..JoypadState::default() };
    advance(&mut gba, 900);
    gba.set_joypad(start);
    advance(&mut gba, 4);
    gba.set_joypad(JoypadState::default());
    advance(&mut gba, 800);

    let title = gba.framebuffer_rgba().to_vec();
    assert!(title.chunks_exact(4).any(|pixel| pixel[0] != pixel[2]));

    gba.set_joypad(start);
    advance(&mut gba, 4);
    gba.set_joypad(JoypadState::default());
    advance(&mut gba, 120);
    assert_eq!(gba.runtime_error(), None);
    let menu = gba.framebuffer_rgba().to_vec();
    assert_ne!(menu, title);
    // The no-save menu has a lavender backdrop and a pale selected item.
    let pixel = |frame: &[u8], x: usize, y: usize| {
        let offset = (y * 240 + x) * 4;
        [frame[offset], frame[offset + 1], frame[offset + 2]]
    };
    let [r, g, b] = pixel(&menu, 0, 159);
    assert!((130..=150).contains(&r) && (135..=155).contains(&g) && b > 245);
    assert!(pixel(&menu, 30, 20).into_iter().all(|value| value > 245));
    let state_id = gba.save_state_id().unwrap();
    let menu_state = gba.save_state().unwrap();

    gba.set_joypad(JoypadState { a: true, ..JoypadState::default() });
    advance(&mut gba, 4);
    gba.set_joypad(JoypadState::default());
    advance(&mut gba, 520);
    let new_game = gba.framebuffer_rgba();
    assert_ne!(new_game, menu);
    assert_eq!(gba.runtime_error(), None);

    if let Some(directory) = env::var_os("EMU_TEST_FRAME_DIRECTORY") {
        let directory = PathBuf::from(directory);
        for (name, frame) in [
            ("pokemon-title.ppm", title.as_slice()),
            ("pokemon-menu.ppm", menu.as_slice()),
            ("pokemon-new-game.ppm", new_game),
        ] {
            let mut ppm = b"P6\n240 160\n255\n".to_vec();
            ppm.extend(frame.chunks_exact(4).flat_map(|pixel| pixel[..3].iter().copied()));
            fs::write(directory.join(name), ppm).unwrap();
        }
    }

    assert!(gba.load_state(&menu_state[..menu_state.len() - 1]).is_err());
    drop(gba);

    let mut gba = Mgba::open(&library, None).unwrap();
    gba.load_rom(&rom).unwrap();
    assert_eq!(gba.save_state_id(), Some(state_id));
    gba.load_state(&menu_state).unwrap();
    assert_eq!(gba.framebuffer_rgba(), menu);
    gba.set_joypad(JoypadState { a: true, ..JoypadState::default() });
    advance(&mut gba, 4);
    gba.set_joypad(JoypadState::default());
    advance(&mut gba, 520);
    assert_ne!(gba.framebuffer_rgba(), menu);
    assert_eq!(gba.runtime_error(), None);
}
