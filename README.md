# emu-core

![emu-core, uma central de emulação em Rust](docs/images/emu-core.png)

Central de emulação em Rust para **Game Boy**, **Super Nintendo** e **PlayStation**. O projeto começou como um exercício para entender como Rust lida com memória e evoluiu para uma biblioteca que reúne três núcleos de emulação e pode ser navegada com teclado ou controle.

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

Clique em **Pasta** e selecione a pasta principal da sua coleção. O aplicativo procura arquivos `.gb`, `.sfc`, `.smc` e `.cue` também nas subpastas. Use **Abrir ROM…** para selecionar um jogo individual.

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

### PlayStation

O núcleo é experimental e suporta imagens BIN/CUE de faixa única. Mantenha o CUE junto do BIN que ele referencia. O frontend detecta automaticamente uma OpenBIOS de 512 KiB em `PS1/BIOS/openbios.bin`. Também é possível indicar outro arquivo em **Configurações**. O caminho escolhido tem prioridade.

Os jogos de PS1 abrem em uma janela dedicada. **F11** alterna a tela cheia e **Esc** fecha a janela do jogo. A primeira fase de Crash Bandicoot foi validada com vídeo, controle e áudio estéreo. A compatibilidade varia por jogo, e o memory card ainda não foi implementado.

### Estados salvos do SNES

Use **F5** para salvar e **F8** para carregar, ou abra o menu **Estado** durante o jogo. Cada ROM tem um slot em `save-states/`, no diretório de execução. Salvar novamente substitui o estado anterior.

## Arquitetura

| Crate | Responsabilidade |
| --- | --- |
| [emu-core](crates/emu-core/) | Contrato comum de emulação para os núcleos de cartucho, incluindo vídeo e controles. |
| [emu-gb](crates/emu-gb/) | Game Boy clássico (DMG), com CPU LR35902, renderização por linha, áudio de quatro canais e cartuchos ROM-only, MBC1 e MBC3. |
| [emu-snes](crates/emu-snes/) | Super Nintendo, com CPU 65C816, vídeo, áudio e estados salvos. |
| [emu-ps1](crates/emu-ps1/) | Núcleo autoral de PlayStation, com CPU MIPS, GTE, GPU, SPU, leitor de CD e controle digital. |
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
