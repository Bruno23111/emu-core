use emu_ps1::{disc::Disc, Ps1};
use std::path::Path;
use std::ffi::OsString;

struct PadPress {
    start: u64,
    end: u64,
    buttons: u16,
}


fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args_os().skip(1);
    let usage = "Uso: emu-ps1 [--press <início:duração:botões>]... [--bios | --disc] <arquivo> [instruções [imagem.ppm]]\n     emu-ps1 [--press <início:duração:botões>]... --boot <bios.bin> <disco.cue> [instruções [imagem.ppm]]\n     Início e duração são contados em instruções. Botões: start, select, cross, circle, square, triangle, up, down, left, right, l1, l2, r1, r2.";
    let mut presses = Vec::new();
    let mut first = args.next().ok_or(usage)?;
    while first == "--press" {
        let spec = args.next().ok_or(usage)?;
        presses.push(parse_press(spec.to_str().ok_or(usage)?)?);
        first = args.next().ok_or(usage)?;
    }
    let boot_with_disc = first == "--boot";
    let boot_bios = first == "--bios" || boot_with_disc;
    let boot_disc = first == "--disc";
    let path = if boot_bios || boot_disc { args.next().ok_or(usage)? } else { first };
    let inserted = if boot_with_disc { Some(args.next().ok_or(usage)?) } else { None };
    let steps = args.next()
        .map(|value: OsString| value.to_str().ok_or(usage)?.parse::<u64>().map_err(|_| usage))
        .transpose()?
        .unwrap_or(1000);
    let output = args.next();
    if args.next().is_some() {
        return Err(usage.into());
    }

    let bytes = if boot_disc {
        Disc::open(Path::new(&path))?.boot_executable()?
    } else {
        std::fs::read(path)?
    };
    let mut machine = if boot_bios {
        Ps1::from_bios(&bytes)?
    } else {
        Ps1::from_executable(&bytes)?
    };
    if let Some(path) = inserted {
        machine.insert_disc(Disc::open(Path::new(&path))?);
    }
    let mut transitions = presses.iter().flat_map(|press| [press.start, press.end])
        .collect::<Vec<_>>();
    transitions.sort_unstable();
    transitions.dedup();
    let mut transitions = transitions.into_iter().peekable();
    for count in 0..steps {
        if transitions.peek() == Some(&count) {
            transitions.next();
            let buttons = presses.iter().filter(|press| press.start <= count && count < press.end)
                .fold(0, |buttons, press| buttons | press.buttons);
            machine.set_pad_buttons(buttons);
        }
        if let Err(error) = machine.step() {
            eprint!("{}", String::from_utf8_lossy(&machine.take_debug_output()));
            return Err(format!("Após {count} instruções, PC={:#010x}: {error}", machine.pc()).into());
        }
    }
    eprint!("{}", String::from_utf8_lossy(&machine.take_debug_output()));
    if let Some(path) = output {
        std::fs::write(path, machine.display_ppm())?;
    }
    println!("PC={:#010x}", machine.pc());
    let (status, cause, epc) = machine.exception_state();
    println!("COP0 SR={status:#010x} CAUSE={cause:#010x} EPC={epc:#010x}");
    for (index, value) in machine.registers().iter().enumerate() {
        println!("r{index:02}={value:#010x}");
    }
    Ok(())
}

fn parse_press(spec: &str) -> Result<PadPress, Box<dyn std::error::Error>> {
    let mut parts = spec.splitn(3, ':');
    let invalid = "Use --press início:duração:botão[+botão]";
    let start = parts.next().ok_or(invalid)?.parse::<u64>()?;
    let duration = parts.next().ok_or(invalid)?.parse::<u64>()?;
    let end = start.checked_add(duration).filter(|&end| end > start).ok_or(invalid)?;
    let mut buttons = 0;
    for button in parts.next().ok_or(invalid)?.split('+') {
        let bit = match button {
            "select" => 0,
            "start" => 3,
            "up" => 4,
            "right" => 5,
            "down" => 6,
            "left" => 7,
            "l2" => 8,
            "r2" => 9,
            "l1" => 10,
            "r1" => 11,
            "triangle" => 12,
            "circle" => 13,
            "cross" => 14,
            "square" => 15,
            _ => return Err(format!("Botão PS1 desconhecido: {button}").into()),
        };
        buttons |= 1 << bit;
    }
    Ok(PadPress { start, end, buttons })
}
