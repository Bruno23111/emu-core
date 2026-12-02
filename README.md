# EMU-CORE

Plataforma multi-emulador modular escrita em **Rust**, começando pelo **Game Boy clássico (DMG)** e projetada para receber novos núcleos de consoles no futuro (SNES, Nintendo 64, Nintendo 3DS).

---

## Arquitetura do Workspace

- **`crates/emu-core`**: Contrato agnóstico de hardware (`EmulatorCore`, `JoypadState`, `VideoSpec`), sem dependências de janela, áudio ou sistema operacional.
- **`crates/emu-gb`**: Núcleo de emulação do Game Boy (DMG):
  - **CPU:** Sharp LR35902 (SM83) completa com prefixo `0xCB`, interrupções, `EI`/`DI`/`HALT` e estado pós-boot ROM.
  - **PPU:** Renderização por scanline (`160x144` RGBA) com Background, Window, até 40 Sprites OAM (8x8 / 8x16), prioridades e interrupções `STAT`.
  - **APU:** 4 canais de áudio (Pulse 1 + Sweep, Pulse 2, Wave + Wave RAM, Noise LFSR), Frame Sequencer a `512 Hz` e saída estéreo a `44.1 kHz`.
  - **Barramento & Periféricos:** Mapa de 64 KiB, Timer (`DIV`/`TIMA`/`TMA`/`TAC`), Joypad (`0xFF00`), OAM DMA (`0xFF46`) e Porta Serial (`0xFF01`/`0xFF02`).
  - **Cartuchos:** Suporte a **ROM-only**, **MBC1** e **MBC3** (bancos de ROM e RAM externa).
- **`crates/emu-frontend`**:
  - **Interface Gráfica (`eframe` / `egui` + `cpal` + `rfd`):** Hub de emulação com biblioteca de ROMs, captura automática de tela título para os cards, favoritos, busca, áudio em tempo real, seleção de paletas DMG, escala (`2x`/`4x`/`6x`), *Integer Scaling*, tela cheia (`F11`) e remapeamento de teclas persistido em `emu_config.toml`.
  - **Modo Headless (CLI):** Execução sem janela imprimindo a saída da porta serial no `stdout` (ideal para ROMs de teste do Blargg) e exportação opcional de frames em `.ppm`.

---

## Como Executar

### Interface Gráfica (Emulation Hub)
```powershell
cargo run -p emu-frontend
```

Ou abrindo diretamente uma ROM:
```powershell
cargo run -p emu-frontend -- "caminho\para\jogo.gb"
```

### Biblioteca por console

No frontend, clique em **Pasta** e selecione a pasta principal da biblioteca.
O aplicativo busca jogos de Game Boy, SNES e arquivos CUE de PlayStation nas subpastas.

```text
Emulacao/
├── Game Boy/
│   └── jogo.gb
├── SNES/
│   └── jogo.sfc
└── PS1/
    ├── BIOS/
    │   └── openbios.bin
    └── Nome do jogo/
        ├── jogo.cue
        └── jogo.bin
```

Para imagens de PS1 em BIN/CUE, mantenha o CUE junto dos arquivos BIN
que ele referencia. Escolha **PlayStation** na biblioteca ou o ícone de disco no
Big Picture e selecione o jogo. O frontend detecta automaticamente a OpenBIOS
de 512 KiB em `PS1/BIOS/openbios.bin`. Você também pode escolher outra BIOS em
**Configurações**. O caminho escolhido fica salvo e tem prioridade.

O núcleo de PS1 é experimental. Use uma imagem BIN/CUE de faixa única e execute
o frontend com `cargo run --release -p emu-frontend` para jogar. Cada jogo de PS1
abre em uma janela dedicada. Pressione **Esc** para fechá-la e voltar à biblioteca.

### Modo Headless (Testes / Serial)
```powershell
cargo run -p emu-frontend -- "caminho\para\teste.gb" 120 --dump-ppm frame.ppm
```

### Estados salvos do SNES

Durante o jogo, abra o menu **Estado** ou use **F5** para salvar e **F8** para carregar.
Cada ROM tem um slot na pasta `save-states/` do diretório de execução.
Salvar novamente substitui o slot da ROM. Para continuar depois de fechar o app, abra a mesma ROM e pressione **F8**.

### Testes Unitários
```powershell
cargo test
```

---

## Controles Padrão

| Botão Game Boy | Tecla Padrão |
| :--- | :--- |
| **D-Pad** | Setas (`Up`, `Down`, `Left`, `Right`) |
| **A** | `Z` |
| **B** | `X` |
| **Start** | `Enter` |
| **Select** | `Shift` / `Backspace` |
| **Tela Cheia** | `F11` (`Esc` para sair) |

*(Todas as teclas de controle podem ser remapeadas diretamente na aba **CONTROLLERS** da interface.)*
