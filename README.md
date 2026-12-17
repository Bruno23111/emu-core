# emu-core

![emu-core, uma central de emulação em Rust](docs/images/emu-core.png)

Central de emulação em Rust para **Game Boy**, **Super Nintendo** e **PlayStation**, com um núcleo experimental de **Nintendo 64**. O projeto começou como um exercício para entender como Rust lida com memória e evoluiu para uma biblioteca navegável com teclado ou controle.

## Interface

### Big Picture

Modo em tela cheia com carrossel de capas, filtros por console e atalhos que mudam conforme o dispositivo usado. Use **F11** na biblioteca para abrir o modo. Navegue na horizontal com as setas, o direcional ou o analógico esquerdo. **Baixo** leva ao menu inferior e **Cima** volta aos jogos. Confirme com **Enter**, **A** no Xbox ou **cruz** no DualSense.

![Big Picture com Crash Bandicoot selecionado no carrossel](docs/images/big-picture.png)

### Biblioteca desktop

Organize os jogos por console, busque por título e alterne entre grade e lista. A biblioteca também reúne favoritos e jogos recentes.

![Biblioteca desktop do emu-core no modo grade](docs/images/biblioteca-desktop.png)

## Como executar

Na raiz do repositório:

```bash
cargo run --release -p emu-frontend
```

Clique em **Pasta** e selecione a pasta principal da sua coleção. O aplicativo procura arquivos `.gb`, `.gba`, `.sfc`, `.smc`, `.cue` e `.z64` também nas subpastas. Use **Abrir ROM…** para selecionar um jogo individual.

```text
Emulacao/
├── Game Boy/
│   └── jogo.gb
├── Game Boy Advance/
│   └── jogo.gba
├── SNES/
│   └── jogo.sfc
└── PS1/
    ├── BIOS/
    │   └── openbios.bin
    └── Nome do jogo/
        ├── jogo.cue
        └── jogo.bin
```

### Game Boy Advance

O [núcleo GBA](crates/emu-gba/README.md) inclui uma ROM interativa para testes de vídeo e controles. O frontend também oferece um modo de compatibilidade opcional com mGBA Libretro para jogos comerciais como Pokémon Emerald.

### PlayStation

O núcleo é experimental e suporta imagens BIN/CUE de faixa única. Mantenha o CUE junto do BIN que ele referencia. O frontend detecta automaticamente uma OpenBIOS de 512 KiB em `PS1/BIOS/openbios.bin`. Também é possível indicar outro arquivo em **Configurações**. O caminho escolhido tem prioridade.

Os jogos de PS1 abrem em uma janela dedicada. **F11** alterna a tela cheia e **Esc** fecha a janela do jogo. A primeira fase de Crash Bandicoot foi validada com vídeo, controle e áudio estéreo. A compatibilidade varia por jogo. Use a opção de salvar do próprio jogo para gravar no Memory Card do slot 1. O emulador cria o arquivo de 128 KiB em `save-states/ps1-slot1.mcr` no diretório de execução e compartilha esse cartão entre os jogos de PS1.

### Nintendo 64

O núcleo experimental abre cartuchos `.z64` big-endian por boot direto. A versão europeia de **Ocarina of Time (GameCube)** foi usada para validar a tela de título, a criação de um arquivo e a sequência de abertura. O RSP, a renderização do RDP e o áudio ainda têm cobertura parcial. O conteúdo da SRAM dura até encerrar a sessão.

A primeira inicialização passa pela abertura do jogo antes de exibir **Press Start**. No teclado padrão, use **Enter** para Start, **Z** para A, **X** para B, **C** para o gatilho Z, **Q/E** para L/R e as **setas** para mover o analógico. **I/K/J/L** correspondem aos botões C de cima, baixo, esquerda e direita. No controle, use o analógico esquerdo para mover e o direito para os botões C.

Gere a ROM de teste e abra-a diretamente no frontend:

```bash
cargo run -p emu-n64 --example color_bars -- /tmp/n64-color-bars.z64
cargo run -p emu-frontend -- /tmp/n64-color-bars.z64
```

A ROM desenha quatro faixas horizontais em vermelho, verde, azul e branco. Para exportar a imagem sem abrir a janela:

```bash
cargo run -p emu-frontend -- /tmp/n64-color-bars.z64 3 --dump-ppm /tmp/n64-frame.ppm
```

### Estados salvos do SNES

Use **F5** para salvar e **F8** para carregar, ou abra o menu **Estado** durante o jogo. Cada ROM tem um slot em `save-states/`, no diretório de execução. Salvar novamente substitui o estado anterior.

## Arquitetura

| Crate | Responsabilidade |
| --- | --- |
| [emu-core](crates/emu-core/) | Contrato comum de emulação para os núcleos de cartucho, incluindo vídeo e controles. |
| [emu-gb](crates/emu-gb/) | Game Boy clássico (DMG), com CPU LR35902, renderização por linha, áudio de quatro canais e cartuchos ROM-only, MBC1 e MBC3. |
| [emu-gba](crates/emu-gba/) | Game Boy Advance experimental, com instruções ARM e vídeo bitmap em modo 3. |
| [emu-snes](crates/emu-snes/) | Super Nintendo, com CPU 65C816, vídeo, áudio e estados salvos. |
| [emu-ps1](crates/emu-ps1/) | Núcleo autoral de PlayStation, com CPU MIPS, GTE, GPU, SPU, leitor de CD e controle digital. |
| [emu-n64](crates/emu-n64/) | Núcleo experimental de Nintendo 64 com CPU VR4300, RSP, RDP, saída via VI e controle Joybus. |
| [emu-frontend](crates/emu-frontend/) | Interface em egui, biblioteca, Big Picture, saída de áudio via cpal e suporte a controles via GilRs. |

### Execução sem interface

Execute uma ROM de Game Boy por 120 quadros, com saída serial no terminal e exportação de imagem em PPM:

```bash
cargo run --release -p emu-frontend -- "caminho/para/teste.gb" 120 --dump-ppm frame.ppm
```

Para iniciar o núcleo de PS1 com BIOS e disco e executar um número determinado de instruções:

```bash
cargo run --release -p emu-ps1 -- --boot "caminho/para/openbios.bin" "caminho/para/jogo.cue" 1000000
```

Para executar os testes do workspace:

```bash
cargo test
```
