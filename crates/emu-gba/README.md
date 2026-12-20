# Game Boy Advance

O núcleo experimental inicia a ROM diretamente em modo ARM, sem BIOS, e renderiza o modo bitmap 3 em 240×160. O núcleo executa a ROM de teste e percorre a inicialização ARM e as primeiras instruções Thumb de Pokémon Emerald e retorna da chamada de BIOS `SWI 0x01` (`RegisterRamReset`), implementada diretamente no núcleo. A ROM configura `WAITCNT`, executa transferências múltiplas Thumb e conclui uma cópia imediata pelo DMA 3. A ROM configura `IME`, lê `DISPSTAT` e passa pela chamada de BIOS `CpuSet` e pela configuração dos registradores de DMA, até a escrita em `SOUNDCNT_X` (`0x04000084`). O registrador aceita a escrita e permite ler de volta o bit de habilitação global do áudio. O núcleo implementa `CpuSet` e `CpuFastSet` para cópia e preenchimento de memória. O núcleo aproxima a temporização das linhas a partir do orçamento de instruções e registra pedidos de interrupção de vídeo e do DMA 3 em `IF`. A CPU ainda não executa os tratadores. O DMA 3 cobre transferências imediatas de 16 e 32 bits para RAM e memória de vídeo. O valor de `WAITCNT` pode ser lido de volta, mas ainda não altera a temporização do cartucho. A temporização por ciclos, os controles, o áudio e os saves ficam para entregas posteriores.

Execute na raiz do workspace para gerar a ROM e abrir a janela do frontend.

```bash
cargo run -p emu-gba --example gba_color_bars -- /tmp/gba-color-bars.gba
cargo run -p emu-frontend -- /tmp/gba-color-bars.gba
```

A ROM pinta três faixas horizontais em vermelho, verde e azul. Para exportar o primeiro quadro sem abrir a janela:

```bash
cargo run -p emu-frontend -- /tmp/gba-color-bars.gba 1 --dump-ppm /tmp/gba-frame.ppm
```

Para testar vídeo e controles, gere a variante interativa e abra-a no frontend. As barras ficam brancas enquanto um botão do GBA está pressionado e reaparecem ao soltá-lo.

```bash
cargo run -p emu-gba --example gba_color_bars -- /tmp/gba-controles.gba --interactive
cargo run -p emu-frontend -- /tmp/gba-controles.gba
```

## Modo de compatibilidade com mGBA

O frontend pode carregar um módulo mGBA Libretro indicado em `EMU_GBA_MGBA_CORE`. O modo oferece vídeo, áudio, controles e saves de cartucho sem precisar de uma BIOS externa. A biblioteca precisa ser um módulo mGBA Libretro de confiança. Sem a variável, o frontend procura `mgba_libretro.so` junto ao executável, no diretório `gba-compat` ao lado do perfil de compilação (como `target/gba-compat`) e em `target/gba-compat` a partir do diretório de trabalho. Se nenhum módulo for encontrado, arquivos `.gba` usam o núcleo experimental.

Com o módulo compilado em `target/gba-compat/mgba_libretro.so`, execute na raiz do workspace:

```bash
EMU_GBA_MGBA_CORE="$PWD/target/gba-compat/mgba_libretro.so" \
  cargo run -p emu-frontend
```

Selecione **Pokémon Emerald** na biblioteca e use **Enter** para Start. Em modo gráfico, os saves internos do jogo são gravados em `save-states/gba-*.sav`. Para salvar o ponto atual da emulação, use **F5**. Para retomar, use **F8**. O menu **Estado** oferece os mesmos comandos. Há um estado por ROM, gravado em `save-states/*.state`.

Para reconstruir o módulo no Linux, compile o alvo `mgba_libretro` de uma cópia da [versão 0.10.5 do mGBA](https://github.com/mgba-emu/mgba/tree/0.10.5). Os comandos abaixo assumem que o código-fonte foi salvo em `/tmp/mgba`.

```bash
cmake -S /tmp/mgba -B target/gba-compat \
  -DCMAKE_POLICY_VERSION_MINIMUM=3.5 -DCMAKE_BUILD_TYPE=Release \
  -DBUILD_LIBRETRO=ON -DBUILD_QT=OFF -DBUILD_SDL=OFF \
  -DBUILD_GL=OFF -DBUILD_GLES2=OFF -DBUILD_SHARED=OFF -DM_CORE_GB=OFF
cmake --build target/gba-compat --target mgba_libretro
```
