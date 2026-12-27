# Changelog

[English](CHANGELOG.md) · **Português (Brasil)**

Todas as mudanças relevantes do projeto. Formato baseado em
[Keep a Changelog](https://keepachangelog.com/pt-BR/1.1.0/); versões no
[Versionamento Semântico](https://semver.org/lang/pt-BR/).

## [Não lançado]

### Corrigido

- **Sessões ETW de outros programas:** quando outro programa encerrava a sessão ETW do FPS ou das
  colunas `Net in` / `Net out`, o `wintop` podia depois encerrar, ou ligar seus provedores, na
  sessão que o Windows tinha iniciado em seguida com o mesmo número. Agora as sessões são
  encerradas pelo nome.
- **FPS depois que a sessão ETW é encerrada:** o painel do jogo agora mostra a falha e usa as
  fontes do RTSS, como já fazia quando a sessão não abria.

## [1.12.3] - 2026-12-25

### Corrigido

- **Processos ordenados por uma coluna oculta:** esconder a coluna que ordenava a tabela deixava a
  lista numa ordem que nenhum cabeçalho mostrava. Agora ela volta à ordem padrão (CPU).
- **Falhas fora do rodapé:** uma falha das tabelas de sockets (`Conex.`) ou da sessão de rede
  (`Rede in` / `Rede out`) aparecia em vermelho na aba Processos, mas não na contagem do rodapé
  nem no `wintop-debug.log`.
- **Cor de fundo do terminal depois de uma falha ao abrir:** com um tema que define o próprio
  fundo, um erro na abertura deixava o terminal com essa cor.
- **Atualização portátil sem o marcador `.portable`:** atualizar uma cópia portátil que tinha
  perdido o marcador do próprio terminal não o gravava de novo quando a versão do terminal era a
  mesma.
- **Tema perdido com `NO_COLOR`:** com a variável `NO_COLOR` definida, salvar qualquer outra opção
  trocava o tema configurado por `mono` no `config.toml`.
- O título `active` do gráfico de discos aparecia em inglês na interface em português.

## [1.12.2] - 2026-12-24

### Corrigido

- **Vários pools do Storage Spaces:** com dois ou mais pools, os discos membros de todos eles
  apareciam embaixo do último disco virtual, e nenhum disco virtual tinha temperatura. Agora cada
  disco virtual mostra os próprios membros, a contagem deles quando recolhidos e a maior
  temperatura entre eles.

## [1.12.1] - 2026-12-23

### Corrigido

- **Letras de `subst` contadas como unidades:** uma letra que o `subst` apontava para uma unidade
  inteira aparecia ao lado da verdadeira (`D: X:`) e o espaço livre do disco era somado duas
  vezes. Agora só aparecem as letras de volumes reais.
- **Restos de pixels embaixo de um gráfico:** quando uma linha de texto entrava ou saía de uma
  caixa (ao abrir um jogo, por exemplo) e o gráfico ficava mais baixo, algumas linhas de pixels
  do gráfico mais alto continuavam embaixo do novo.

## [1.12.0] - 2026-12-22

### Adicionado

- **Rede por processo:** a aba Processos tem duas colunas ordenáveis novas, `Rede in` e
  `Rede out`, com o que cada processo recebe e envia por segundo (na unidade de `net_unit`). Os
  números vêm dos eventos de rede do kernel do Windows, sem abrir nenhum processo, e só são
  coletados com as colunas na tela. Ligadas por padrão (`proc_net_cols`, também em `F2` Opções
  -> Processos).

### Alterado

- **Grade por núcleo mais compacta:** o clock de cada processador lógico agora fica na mesma
  linha do uso também em células mais estreitas (a unidade encurta para `GHz` sem o espaço ou
  para `G` quando falta lugar), e a linha liberada vai para o gráfico.
- **Só a parte do gráfico que mudou é redesenhada:** um gráfico ou barra Sixel era enviado
  inteiro a cada mudança, e o Windows Terminal repinta a linha inteira da tela, texto incluído,
  para cada linha que uma imagem toca. Agora o gráfico envia as linhas do pico mais alto até a
  base, e a barra só as colunas ou linhas que se moveram. Os pixels na tela são os mesmos.
- **Menos trabalho quando ninguém está olhando:** as listas de processos e da GPU deixam de ser
  coletadas com a janela minimizada (a não ser com um painel de detalhes aberto) ou com a tela
  pausada, e são lidas de novo assim que ela volta. A espera por uma tecla não acorda mais o host
  do console dez vezes por segundo.
- **Menos chamadas ao driver da GPU:** a velocidade das ventoinhas é lida a cada 2 s, e a margem
  térmica quando a temperatura do núcleo muda (ou a cada 5 s).

## [1.11.2] - 2026-12-21

### Alterado

- **Menos trabalho para o terminal ao desenhar:** cada quadro chega ao Windows Terminal numa só
  escrita; nada é desenhado com a janela minimizada (histórico, mínimos e máximos da sessão e
  eventos continuam sendo registrados, e a tela é redesenhada ao restaurar); gráficos e barras
  Sixel iguais aos que já estão na tela não são reenviados, e as atualizações de FPS a cada
  250 ms redesenham só o texto. Arrastar o mouse e soltar botões não acordam mais a interface, e
  a tela pausada não é mais redesenhada pelo relógio.
- **Menos memória e menos cópias:** os históricos dos gráficos guardam amostras de 32 bits em
  anéis que nunca são deslocados, séries que nunca tiveram dado não ocupam memória, a lista de
  processos é compartilhada entre a coleta e a interface em vez de copiada, buffers grandes de
  consulta voltam a encolher depois de um pico, os buffers de jogo são liberados quando o jogo
  fecha e o `config.toml` não fica mais em memória depois de lido (ao gravar, o arquivo é lido
  de novo e mantém seus comentários).
- **Menos alocações na interface e nos coletores:** limpeza de texto, formatação, tradução,
  filtros de tabela e abas ocultas evitam alocações por quadro; a ordem e a árvore de Processos
  e as linhas quebradas de Eventos ficam em cache; colunas fora da tela são puladas. O ETW pede
  ao Windows só os eventos de DXGI e PresentMon que o wintop lê (volta ao filtro só por PID se o
  Windows recusar o filtro de eventos) e os entrega uma vez por buffer; as leituras de RTSS, PDH,
  NVML, VRAM, sockets, caminhos e temperatura de disco reaproveitam seus buffers.
- **Temperatura de disco:** uma ponte USB sem sensor de temperatura e sem repasse de SMART não é
  mais aberta de novo a cada 60 s, e discos acordados fazem uma consulta de presença a menos por
  leitura.
- **Dependências:** `autocfg` 1.5.1 → 1.5.2 no `Cargo.lock`.

## [1.11.1] - 2026-12-20

### Corrigido

- **Atalho fixado na barra de tarefas antes da 1.11.0, ou fixado a partir de uma janela que
  ainda não tinha a identidade do wintop:** ele continuava abrindo o Windows Terminal portátil
  sozinho, sem elevação, que falhava com 0x800702E4 ("requer elevação"). Agora o wintop regrava
  esse atalho no lugar como o seu atalho do Menu Iniciar sem UAC ao abrir e ao ser instalado ou
  atualizado, então o atalho abre o wintop e divide um botão com a janela. Um terminal aberto
  sozinho também dispara a tarefa `wintop` (pedido do UAC numa cópia portátil) em vez de falhar.

## [1.11.0] - 2026-12-20

### Adicionado

- **Posição da janela lembrada:** o wintop reabre no monitor e na posição que a janela tinha ao
  fechar, maximizado nesse monitor com `start_maximized` (o padrão). A posição é gravada a cada
  2 s enquanto o wintop roda, então fechar a janela pelo X também a guarda; um monitor que não
  está mais conectado volta à abertura normal. `remember_window = false` no `config.toml`
  desliga.

### Corrigido

- **Fixar na barra de tarefas:** fixar a janela aberta do wintop fixava o Windows Terminal
  portátil puro, que abre sem elevação e falhava com "The requested operation requires
  elevation" (0x800702E4); um atalho fixado pelo Menu Iniciar também aparecia como um segundo
  botão ao lado da janela aberta. Agora a janela do terminal e o atalho do Menu Iniciar têm a mesma
  identidade na barra de tarefas, então dividem um botão, e fixar a janela aberta guarda a tarefa
  `wintop` (sem pedido do UAC; o próprio exe numa cópia portátil). A atualização de dentro do
  wintop também regrava o atalho do Menu Iniciar. Um fixado antigo feito pela janela precisa ser
  desafixado e fixado de novo uma vez.

## [1.10.0] - 2026-12-20

A atualização de dentro do wintop a partir da 1.9.x leva tudo; o setup só é necessário em
instalações novas e em atualizações a partir da 1.7.x ou anterior.

### Adicionado

- **Caixa de hardware sobre as tabelas de Processos e GPU:** a aba **Processos** mostra a caixa
  CPU + memória da aba Geral acima da tabela, e a aba **GPU** mostra a caixa GPU + VRAM completa
  (gráfico de uso, engines, clocks, temperatura e margem térmica, potência, fans, PCIe), não só a
  VRAM. A caixa ocupa cerca de 40% da aba, nunca menos que as 23 linhas do detalhe completo, e a
  tabela fica com pelo menos 12; uma janela com menos de 37 linhas mostra só a tabela, como antes.
  Sob a caixa da GPU, a tabela não repete mais a barra de VRAM e a linha do adaptador. Os dados já
  eram coletados: só o desenho é novo.

### Alterado

- **Codificação Sixel dos gráficos mais rápida:** cerca de 35% menos tempo por quadro para
  codificar os gráficos em pixels, com a mesma saída byte a byte (um teste fixa os bytes de um
  quadro completo da aba Geral). Os números são escritos sem a maquinaria de formatação, e a parte
  vazia de cada coluna do gráfico é pulada em vez de testada pixel a pixel.

## [1.9.2] - 2026-12-14

O programa em si não mudou desde a 1.9.1; esta versão traz o instalador gerado pelo Inno Setup 7.
A atualização de dentro do wintop a partir da 1.9.x leva tudo; o setup só é necessário em
instalações novas e em atualizações a partir da 1.7.x ou anterior.

### Alterado

- **Instalador gerado com o Inno Setup 7.1.1, como setup nativo de 64 bits:**
  `wintop-<versão>-setup.exe` agora é um executável x64 (`SetupArchitecture=x64`, ASLR de alta
  entropia) compilado pela edição de 64 bits do Inno Setup 7, fixada em `scripts/ensure-inno.ps1`
  (SHA-256 e o assinante Authenticode `Pyrsys B.V.` conferidos antes de executar).
  `scripts/package.ps1` recusa um ISCC mais antigo, e `scripts/check-deps.ps1` acompanha a linha
  Inno Setup 7. O que o setup instala não mudou.

## [1.9.1] - 2026-12-13

A versão 1.8.0 não foi publicada (a tag existe, sem release), e a 1.9.0 foi publicada poucas
horas antes desta: estas notas cobrem tudo desde a 1.7.2, mais a atualização do compilador Inno
Setup 6.7.4, ferramentas de CI e lockfile.

**Atualizando a partir da 1.7.x ou anterior pelo próprio wintop**, só o `wintop.exe` e a pasta
`modules\` são trocados: o atualizador antigo é anterior ao terminal embutido, então o wintop
continua no `conhost`. Rode o `wintop-1.9.1-setup.exe` uma vez para ter o Windows Terminal
portátil; as atualizações a partir da 1.9.x levam a pasta `terminal\` e passam a tarefa agendada
para ele.

### Adicionado

- **Script de auditoria pré-release (`scripts/check-deps.ps1`):** checagem somente leitura de
  `cargo audit`, atualizações elegíveis do lockfile, toolchain Rust, Windows Terminal / PawnIO /
  Inno Setup fixados, ferramentas da CI e GitHub Actions por SHA respeitando o cooldown de 7 dias.

- **Gráficos e barras de alta resolução em Sixel nativo (padrão via `graph_symbols = "auto"`):**
  - Renderiza séries temporais, medidores horizontais, termômetros verticais e barras segmentadas
    de RAM/VRAM em resolução de pixel no Windows Terminal 1.25 (com fallback automático para braille
    em modais ou terminais sem Sixel).
  - Gradientes suaves de 48 paradas com difusão de erro 1D vertical (preservando RLE horizontal
    para < 4 KB por gráfico e ~0,16% de CPU total mesmo sob 100% de CPU), anti-aliasing analítico
    de borda/inclinação, série `under` escurecida combinando com o gradiente (tempo de kernel da CPU
    e FPS real no frame gen), fundo opaco `#0`, diff por widget e apagamento cirúrgico apenas de
    células vazias desocupadas.
- **Recursos de protocolo e acabamento vetorial do Windows Terminal 1.25:**
  - Sondagem de capacidades na abertura (`DECRQM ?2026`, teclado Kitty `CSI ? u`, `OSC 11`,
    `CSI 16 t`, `DA1`), `theme = "auto"` (sincroniza com o fundo claro/escuro via `OSC 11`),
    progresso do auto-update na barra de tarefas (`OSC 9;4`), fallback de clipboard via `OSC 52` e
    conectores vetoriais (`├─`/`╰─` nas árvores, junções
    `├`/`┤` nos divisores de seção e divisores internos tracejados `┆`/`┄`).
- **Painéis inferiores acoplados de detalhe (`Enter` em `2 Processos` e `3 GPU`):**
  - Layout em duas colunas (métricas à esquerda + divisor vertical + gráficos altos à direita) com
    foco fixo no processo até fechar (`Enter`, `Esc`, `[× fechar]` ou trocar de aba).
  - Novo painel de detalhe de processo na aba `3 GPU` abrindo com zero handles de processo
    (ADR 0004) e leitura sob demanda de runtimes (`[r]`, nunca em jogos/apps com hook RTSS); tabela
    `3 GPU` separa `CPU%` e `RAM` em colunas próprias e adiciona `Caminho`.
- **Opção `Cor nos % de uso` (`color_usage_pct` no `config.toml` e `F2 Opções -> Interface`):**
  - Alterna de forma consistente a cor de gradiente em todos os percentuais de uso (CPU total,
    núcleos `C0..C15`, GPU principal, engines da GPU, `atv%` dos discos, tabelas de Processos/GPU,
    painéis de detalhe e `(xx%)` das barras).
- **Barras de rolagem proporcionais na borda direita (`┃`)** nas abas `2 Processos`, `3 GPU` e
  `4 Sensores`.

### Alterado

- **Windows Terminal portátil substitui o `conhost` (ADR 0009):** o `wintop` passa a embarcar uma
  cópia portátil enxuta e endurecida do Windows Terminal (`1.25.3131.0`, conferida por SHA-256 e
  Authenticode da Microsoft, instalador de ~8,1 MB / ZIP de ~11,4 MB) com isolamento `.portable`,
  barra de título padrão do Windows sem abas, Cascadia Mono, saída sincronizada DEC (modo 2026) e
  CPU do host ~4× menor que o `conhost` (`0,05%` contra `0,21%`), sem tocar no Windows Terminal
  instalado do usuário.
  - **Endurecimento da janela elevada:** remove `Microsoft.Terminal.Settings.Editor.dll` (fail-closed),
    `elevate-shim.exe`, `WindowsTerminalShellExt.dll` e `wt.exe`; a tarefa agendada sem UAC abre
    `WindowsTerminal.exe` diretamente; desabilita detecção de URLs, menu de contexto, fontes de
    perfis dinâmicos e 45 atalhos de escape no `terminal\settings\settings.json` protegido por ACL;
    e remove o item `Settings` (`0x1000`) do menu de sistema da barra de título em runtime.
  - **Runtime e migração:** abrir `wintop.exe` interativamente no `conhost` relança automaticamente
    no terminal portátil ao lado; `start_maximized` maximiza a janela do terminal portátil via
    `ShowWindowAsync`; o PID do `WindowsTerminal.exe` pai (e `windowsterminal.exe` em
    `[rtss] ignored`) é excluído da detecção de jogos; a troca legada de fonte GDI do `conhost` foi
    removida; o auto-update instala `terminal\` e migra automaticamente tarefas agendadas antigas.
- **Reorganização lado a lado da aba `4 Sensores`:** todos os sensores em texto agrupados à
  esquerda e os gráficos altos de temperatura à direita.
- **Polimento da Visão Geral e das tabelas:** legenda de RAM fixa em 2 linhas balanceadas (ativa vs
  cache/livre), taxas da caixa `net` em colunas fixas (`↑` sobre `↓` com `scale` inline), padding
  simétrico com `temp` alinhado à direita em `disks` e refinamento de alinhamento em `2 Processos`
  e `3 GPU`.
- **Atualização do instalador e ferramentas de build:** Inno Setup fixado atualizado para `6.7.4`
  (verificado por SHA-256 e Authenticode `CN=Pyrsys B.V.`; `scripts/ensure-inno.ps1` agora atualiza
  versões pré-instaladas mais antigas no runner como a `6.7.1`, trazendo a correção do
  `RedirectionGuard` em processos filhos `postinstall`/`runasoriginaluser`), `cargo-llvm-cov` na CI
  atualizado para `0.9.4` (SHA-256 fixo) e dependências transitivas elegíveis do `Cargo.lock` fora
  do cooldown de 7 dias atualizadas (`cc`, `console`, `find-msvc-tools`, `memchr`,
  `signal-hook-registry`).

### Corrigido

- **Estabilidade do layout ao detectar/sair de jogos:** trava `top_h` da Visão Geral e calcula o
  snap da GPU de forma independente de `game_pid`, eliminando o pulo de 1 linha na caixa `game`
  quando um jogo inicia, aloca VRAM, sofre throttle ou fecha.
- **Membros do Storage Space em repouso na abertura:** consulta `IOCTL_DISK_GET_DRIVE_LAYOUT_EX` no
  handle somente-metadados (`access = 0`) servido do cache em memória do `partmgr.sys` sem acordar
  HDDs em repouso, mantendo membros adormecidos agrupados no Storage Space desde o primeiro quadro.
- **Caixa do jogo** sem geração de quadros (Vulkan com Reflex): usa os marcadores `PRESENT_START` /
  `PRESENT_END` do Reflex como fallback de CPU busy / wait quando não chegam eventos DXGI da swap
  chain.
- **Tabelas** (`fit`): divide a largura excedente entre múltiplas colunas `fill` em vez de dar toda
  a sobra a cada uma.

## [1.7.2] - 2026-12-13

### Corrigido

- **Caixa do jogo** com geração de quadros: o CPU busy / wait seguia os quadros apresentados,
  inclusive os gerados (5,3 / 0,3 ms com DLSS frame generation 3x a 60 FPS reais). Agora vem dos
  marcadores de apresentação do Reflex do próprio jogo, um por frame real, como no PresentMon, e
  fica oculto num jogo com geração de quadros sem marcadores do Reflex.
- **Caixa do jogo** sem o tempo de GPU do RTSS (jogos Vulkan): a linha do gargalo dizia
  "limitado pela indisponível neste jogo"; agora diz "limitado pela n/d (indisponível neste
  jogo)".

## [1.7.1] - 2026-12-13

### Adicionado

- Aba **Processos**: coluna `Caminho` com o caminho de cada executável (classe 148, mostrado como
  caminho DOS), ordenável, no fim da tabela, onde ocupa a largura que sobra; ligada por padrão
  (`proc_path_col`, também em `F2` Opções -> Processos) e a primeira a sair em tela estreita.

### Alterado

- Caixa de rede da **Visão geral**: o rótulo `scale` (escala) do gráfico saiu da linha própria
  acima do gráfico e foi para o fim da linha de velocidade (`↑ ... max ...  ↓ ... max ...`); o
  gráfico ganha essa linha e upload e download continuam com a mesma altura. Ele só volta a ter
  linha própria quando não cabe na linha de velocidade.

### Corrigido

- Aba **Processos** (elevado): a coluna `Nome` mostrava o caminho NT completo
  (`\Device\HarddiskVolume5\...\app.exe`), porque a classe 148 põe o caminho inteiro no
  `ImageName`. O nome voltou a ser só o do arquivo, o que corrige também o que o comparava:
  encerrar, afinidade e prioridade falhavam com "already exited" (a checagem de identidade lê
  só o nome do arquivo), a lista de processos críticos deixava de reconhecê-los e a aba GPU
  mostrava caminhos como nome de processo.

## [1.7.0] - 2026-12-12

### Adicionado

- Aba **Processos** (conexões de rede): lê sockets TCP e UDP IPv4/IPv6 por processo via
  `GetExtendedTcpTable` / `GetExtendedUdpTable` (`OWNER_PID`, sem abrir handles de processo —
  seguro para anticheats), exibindo resumo e endpoints ordenados (`ESTABLISHED`, TCP ativo,
  `LISTEN`, UDP) ao vivo dentro do painel de **detalhe do processo** (`Enter`, tecla `r` atualiza)
  e uma coluna ordenável opcional `Conex.` (`proc_conns_col`, padrão `false`, alternável em `F2`
  Opções -> Processos). As tabelas de sockets só são lidas com essa coluna na tela, e uma tabela
  que não pode ser lida mostra `falha` com a causa no cabeçalho da tabela, em vez de contar 0.
- **Caixa de jogo** (ETW): mede **CPU busy / CPU wait** via `DXGI Present_Stop` (evento 43,
  pareado por thread com `Present_Start` segundo as definições do PresentMon) e **latência
  aproximada de render** via NVIDIA Reflex PCL (`SIMULATION_START` → `PRESENT_END` pelo `FrameID`,
  rotulada explicitamente como `aprox.` por não incluir o scanout da tela). Ambos aparecem na
  caixa do jogo quando disponíveis e no `--check --json` (`fps.game.cpu_time`,
  `fps.game.render_latency`).
- Aba **Eventos** (`5 Eventos`): 5ª aba dedicada com anel de até 200 transições da sessão em ordem
  reversa — throttle de GPU (ignorando `idle` e `power cap` normal de APU, atualizando duração e
  pico de watts no mesmo registro), alertas de temperatura de CPU e GPU (com histerese de 2 °C),
  início/fim de jogo, quedas de FPS abaixo da média móvel (com aquecimento e intervalo de 10 s),
  falha prevista pelo SMART e discos abaixo de 10% livres. Traz filtro por categoria (`←`/`→`:
  Todos, GPU, CPU, Jogo, Disco), rolagem, limpeza (`c`) e limiares editáveis em `F2` Opções ->
  Alertas e eventos (`cpu_temp_alert_c`, `gpu_temp_alert_c`, `fps_drop_alert_pct`).
- Janela de tempo dos gráficos na aba **Geral** (`w` na Geral ou `F2` Opções -> Geral, salva em
  `graph_window` no `config.toml`): alterna ao vivo entre `auto` (largura do painel), `1 min`,
  `5 min` e `15 min` com max-pooling que preserva picos curtos e um segundo anel de 5 s para manter
  janelas de 5 e 15 min mesmo em intervalos de 100 ms. Janelas fixas mostram o rótulo (`1 min`,
  `5 min`, `15 min`) na borda das caixas.
- **GPU** (NVIDIA): leitura da margem térmica até a temperatura máxima de operação (o T.Limit
  do `nvidia-smi`; o throttle começa 2 °C depois dela) via `nvmlDeviceGetMarginTemperature`
  (carregado de `System32\nvml.dll`), exibida como `(margem X °C)` na caixa da GPU na aba Geral,
  acompanhada com mínimo/máximo da sessão em **Margem térmica** na aba **Sensores** e exposta em
  `gpu.N.temp_margin` no `--check --json` (estado neutro quando não suportada pelo driver/fabricante).
- Aba **Processos**: coleta atualizada para `NtQuerySystemInformation(SystemFullProcessInformation)`
  (classe 148, sem abrir handles de processo, com fallback automático para a classe 5 sem elevação),
  adicionando as colunas ordenáveis `Usuário` e `Disco` real (alternáveis em `F2` Opções ->
  Processos e salvas em `proc_user_col`/`proc_disk_col`) e o painel de **detalhe do processo**
  (`Enter`) com caminho pelo kernel, linha de comando sob demanda (`c`, só
  `PROCESS_QUERY_LIMITED_INFORMATION` e recusada em jogos/apps com hook do RTSS), usuário, sessão,
  pai, início, prioridade, tempo de CPU usuário/kernel, trocas de contexto, memória privada/pico/virtual,
  faltas de disco, disco real vs E/S total, pacote Store e minigráficos ao vivo de CPU/RAM.
- Menu interativo de **Opções** (`F2` ou botão clicável `[F2 Opções]` na barra de abas) organizado
  em cinco seções (*Interface*, *Geral*, *Processos*, *Alertas e eventos*, *Atualizações e
  depuração*). As mudanças valem na hora e são salvas no `config.toml` (mantendo comentários,
  `[rtss]` e `[colors]`), incluindo troca ao vivo de tema, idioma, símbolos dos gráficos, unidade
  de rede, mouse, depuração, alerta de frametime, Storage Space e ação para abrir a pasta de
  configuração no Explorer.

### Alterado

- Troca de tema (`t`) e recolhimento do Storage Space (`d`) saíram dos atalhos diretos e agora
  ficam no menu de **Opções**.

### Corrigido

- Aba **Processos** (`o` — abrir local do arquivo): roda fora da thread da interface para que
  conferir um caminho em HDD em repouso ou unidade lenta não trave a TUI; exibe o aviso amigável
  de processo encerrado quando o processo sai logo antes da consulta; traduz todos os avisos de
  erro do `o` em `pt-BR`; e trata caminhos redirecionados `\Device\Mup\;...` de unidades de rede.

## [1.6.3] - 2026-12-12

### Adicionado

- Aba **Processos**: `o` abre no Explorer a pasta do executável do processo selecionado, com o
  arquivo selecionado. O caminho vem do kernel pelo PID (`SystemProcessIdInformation`), então o
  processo nunca é aberto: funciona do mesmo jeito em jogos, apps com o hook do RTSS e processos
  protegidos.
- O guia de configuração e controles também está em português
  ([docs/pt-BR/configuration.md](docs/pt-BR/configuration.md)), e as duas versões agora trazem
  as teclas de afinidade (`a`) e prioridade (`n`) da aba Processos e as visões da aba Sensores
  (`z`).

### Corrigido

- Tamanhos e taxas logo abaixo da troca de unidade não aparecem mais com o valor da unidade
  seguinte: 1.048.575 bytes aparece como `1.0 MB` (era `1024.0 KB`) e 999,97 bit/s como
  `1.0 Kbps` (era `1000 bps`).

## [1.6.2] - 2026-12-11

### Alterado

- Afinidade de CPU e prioridade (teclas `a` e `n` na aba Processos) agora funcionam em jogos e
  em qualquer app 3D com o hook do RTSS (por exemplo, programas próprios que desenham com a GPU),
  que antes eram recusados com "app 3D com o hook do RTSS". Essas mudanças só abrem o processo
  com `PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SET_INFORMATION` (o mesmo acesso do
  Gerenciador de Tarefas, sem ler memória); se o Windows ou o anticheat negar o acesso, o processo
  aparece como `protected`. Processos críticos do sistema continuam bloqueados, e a leitura de
  runtimes da aba GPU (que lê a memória do processo) mantém a regra anticheat.

## [1.6.1] - 2026-12-10

### Segurança

- `toml_edit` 0.23 -> 0.25: inclui a correção de pânico ao ler inteiros com base, sublinhado e
  caractere inválido (0.24.1); o `config.toml` passa por esse parser. O arquivo de configuração
  agora também aceita a sintaxe TOML 1.1 (tabelas inline multilinha, vírgula final).
- Dependências atualizadas: `windows` 0.62 -> 0.101 (campos `BOOLEAN` do Win32 agora são `u8`;
  ajustes em `power.rs` e `userfile.rs`), crates indiretos no `Cargo.lock` (respeitando o prazo
  de 7 dias; o `serde` fica na 1.0.228 porque a 1.0.229 foi retirada pelo autor), Rust 1.100.1 e
  `cargo-audit` 0.23.0 na CI. Sem mudança visível: `--check` elevado com as mesmas 219 métricas e
  os mesmos estados da 1.6.0, tempo de CPU e tempos de coleta equivalentes, executável do mesmo
  tamanho.

## [1.6.0] - 2026-12-09

### Adicionado

- Aba **Sensores**: painel `temperatures` com gráficos temporais (*over time*) para **todas as
  temperaturas medidas** (CPU Tctl/Package, CCDs/Cores, todas as GPUs e todos os discos), com
  amostragem de baixa frequência (baldes de 5 s preservando o pico máximo de cada intervalo, até
  1 hora de histórico contínuo com *max-pooling* automático para não perder picos passados). A
  tecla `z` alterna entre visão dividida, gráficos em tela cheia e só tabela (`Esc` volta ao
  padrão; `r` zera o histórico junto com mín/máx).
- Aba **Processos**: balão interativo de **afinidade de CPU** (tecla `a`) com grade selecionável
  de threads (navegação `↑↓←→`/`hjkl` e mouse, `Espaço` alterna, `a` todas, `c` limpar, `v`
  inverter, `e` threads pares/núcleos físicos em CPUs com SMT) e alternância `Tab` entre **só este
  processo** e **toda a árvore de processos** (`parent + create`).
- Aba **Processos**: balão interativo de **prioridade de processo** (tecla `n`) para o processo
  selecionado ou toda a subárvore (`Low`, `Below normal`, `Normal`, `Above normal`, `High`,
  `Realtime`), com confirmação explícita (`y`) ao escolher `Realtime` e tradução completa em
  `pt-BR`.
- Controle de afinidade e prioridade (`src/collect/proc_ctl.rs`) estritamente sob demanda (mantendo
  a listagem contínua 100% sem handles), com privilégio mínimo
  (`PROCESS_QUERY_LIMITED_INFORMATION` / `PROCESS_SET_INFORMATION`), validação de identidade
  (`pid + name + create`), bloqueio de processos críticos do sistema e proteção anticheat (nunca
  abre o jogo ativo nem PIDs com hook do RTSS).

## [1.5.0] - 2026-12-09

### Adicionado

- Telemetria nativa para GPUs AMD via ADLX (`amdadlx64.dll`), complementada por ADL2
  (`atiadlxx.dll`, `ADL2_New_QueryPMLogData_Get`) e propriedades PCIe do Windows PnP
  (`DEVPKEY_PciDevice_CurrentLinkSpeed`/`Width`), carregada sob demanda apenas quando há adaptador
  AMD (`0x1002`) e associada ao DXGI por LUID (fallback por PCI): nome, driver, VBIOS, uso,
  temperatura, clocks (gráfico, memória, vídeo VCN), potência (identificada como `APU pkg` /
  `pacote APU` em APUs integradas), ventoinhas (com estado neutro dedicado em iGPUs), link PCIe,
  atividade de memória (dGPUs) e motivos de limitação (`power cap`, `HW thermal`, `current limit`).
- Suporte a CPUs AMD Zen 3+ Rembrandt (`19h`, `40h–4Fh`, validado no Ryzen 7 7735HS): Tctl e
  potência do pacote via PawnIO + estado neutro `monolithic APU (no CCD sensors)` para CCDs.
- Telemetria nativa de Wi-Fi (`wlanapi.dll`, aberta apenas com interface 802.11 presente, com
  cache de 5 s para manter baixa latência na thread rápida): SSID, padrão (`Wi-Fi 4/5/6/6E/7`),
  banda e canal, sinal em % e RSSI em dBm, segurança e taxas negociadas TX/RX na caixa de rede e
  no `--check`.
- Telemetria de bateria e energia AC para notebooks (`GetSystemPowerStatus` +
  `CallNtPowerInformation(SystemBatteryState)`, cache de 5 s): indicador compacto na barra
  superior (`AC 97%`, `BAT 74% -15.4W 2h35m`), grupo `Battery` na aba Sensores (mín/máx de carga e
  potência) e seção `Power` no `--check`. Oculto automaticamente em desktops sem bateria.
- Modo unificado para APUs integradas: barra única de VRAM (`fixed` + `from RAM`) nas abas Geral e
  GPU, e segmento `GPU` na barra de RAM mostrando a RAM compartilhada alocada pela iGPU (mais a
  VRAM fixa reservada na legenda).
- Unificação de vídeo em GPUs AMD VCN (`*Codec*` sem engine `*Encode*` dedicada): exibe um único
  gráfico `codec` em vez de duplicar `encode`/`decode`, libera o 3º gráfico da grade para a 2ª
  engine mais usada da GPU (fora 3D e vídeo) e substitui `Enc`/`Dec` por `Codec` na aba GPU.

### Alterado

- Severidade visual diferenciada nos motivos de throttling da GPU (abas Geral e Sensores):
  limitações térmicas/HW (`HW thermal`, `SW thermal`, `HW slowdown`, `HW power brake`) destacam em
  `high` + negrito; `power cap`/`current limit` em APUs móveis (envelope normal de TDP) e `idle`
  ficam em tom discreto (`label`), mantendo `warn` (amarelo) para `power cap` em dGPUs.
- Aba GPU em arquiteturas UMA/iGPU separa `Dedicated Usage` (coluna `VRAM`) e `Shared Usage`
  (coluna `Shared`) por processo quando `Non Local Usage == 0 && Local > Dedicated`, preservando o
  cálculo exato de `Paged` a partir de `Total Committed - Local Usage`.
- Cor do segmento `standby` na barra de RAM escurecida em todos os 5 temas (`default`, `nord`,
  `gruvbox`, `dracula`, `mono`) para destacar visualmente a memória ativa em uso.

### Corrigido

- SMBIOS Type 17 (`src/collect/memory.rs`): corrigido erro de deslocamento no `FormFactor`
  (`0x0C` = RIMM, `0x0D` = SODIMM, `0x0E` = SRIMM), que fazia módulos SODIMM aparecerem como RIMM.
- PDH VRAM dedicada em iGPUs/UMA (`src/collect/vram.rs`): `pick_dedicated_map` usa `Dedicated
  Usage` em UMA (onde `Local Usage` inclui RAM compartilhada) mantendo `Local Usage` em dGPUs.
- Engines 3D/Compute em GPUs AMD (`src/collect/gpu_engine.rs`, `src/ui/view/gpu_tab.rs`):
  `High Priority 3D` e `High Priority Compute` são reconhecidas como 3D/Compute em vez de poluir
  `other_engine`.

### Testes

- Novos testes unitários para ADLX/ADL2/PnP PCIe, decodificação de Wi-Fi (`wlanapi`), bateria/AC,
  separação dGPU/UMA em `vram`, vídeo unificado `codec` + 2ª outra engine, barra unificada de VRAM
  em APU, aba GPU UMA/VCN e severidade diferenciada de throttling (310 testes na biblioteca: 284
  ativos + 26 ignorados; 15 testes nos exemplos).

## [1.4.11] - 2026-12-09

### Alterado

- Interface em `pt-BR` traduzida ao máximo: cartão da GPU (potência, vent., limitação, redução,
  gráf, vídeo), memória (confirm., arq. pag, em espera, paginação ent/saí), VRAM (compart.,
  física, sistema, navegador), jogo (GPU ocupada), aba GPU (mecanismos), aba Sensores
  (Vent. 1, Limitação, Limite de redução) e cabeçalho da tabela de discos (barr., tipo, livre,
  atv, leitura, escrita). Termos técnicos de uso corrente (kernel, frametime, handles, commit
  nos processos como "Confirm.", nomes de engine do driver) seguem como no Windows.
- Colunas de rótulos (RAM/commit/pagefile, VRAM/shared/phys e o cartão da GPU) com largura
  calculada pelo texto traduzido: uma tradução mais longa alarga a coluna em vez de sobrepor o
  texto. Conferido em 80x24, 120x30 e 160x48; em inglês o layout é idêntico ao da 1.4.10.

### Corrigido

- Interface em `pt-BR`: textos que apareciam em inglês ("power", "fans", "throttle",
  "slowdown", "system", "browser", "shared", "standby", cabeçalho dos discos com "free" e
  "act read write") e nomes de sensor longos que escondiam o valor na aba Sensores.

### Testes

- Regras de arquitetura verificadas pelo clippy (`clippy.toml`, `disallowed-methods` com o
  motivo na mensagem): PDH localizado, Shared Memory fora do `shm`, `LoadLibrary*`, leitura
  direta do registro, `OpenProcess`, `ReadProcessMemory` e `CreateToolhelp32Snapshot`.
- Alocador contador nos testes (`src/alloc_count.rs`): as leituras do PDH, o desenho dos
  gráficos, a tradução e a escolha do jogo do RTSS têm teste de zero alocação.
- Teste que desenha as telas em `pt-BR` e falha com texto novo sem tradução, e teste que exige
  o mesmo comprimento nas traduções de cabeçalhos alinhados.

## [1.4.10] - 2026-12-04

### Corrigido

- Interface em `pt-BR`: modelos de disco na aba Sensores (por exemplo, contendo palavras como
  `free` ou `used`) passavam pela tabela de tradução e podiam ter partes do nome traduzidas;
  nomes literais de hardware agora ficam isolados na cauda do rótulo (`SensorRow::raw_tail`) e
  `text()` / valores `Ok` não traduzem implicitamente, com teste de regressão dedicado.
- Contagem de falhas de FPS (`Fps::failing_sources`): falhas na sessão ETW passam a ser
  contabilizadas junto às demais fontes de frame timing, e `Catalog` expõe injeções de teste para
  `rtss.etw` e `disk.free`.
- Troca de aba na interface limpa imediatamente os alvos de clique da lista anterior (`hits.list`),
  evitando cliques residuais após mudar de aba.

### Alterado

- Fronteiras de plataforma, arquivos e telemetria aprofundadas (sem mudança visual na interface):
  `win::session_id` centralizado; `userfile::CheckedFile` e `userfile::read_file` com recusa de
  symlinks/junctions/hardlinks e limite de tamanho; `pdh::Query` encapsulando erros e leituras de
  contadores; `debug::Logger` e `DirectLimit` com controle explícito de `Instant`.
- Coletores e pipe do RTSS consolidados: topologia e afinidade de CPU unificadas em
  `CpuTopologyInfo` (`Pin`), `CpuCounter` e traits `AmdIo`/`IntelIo` para PawnIO; `GpuInventory`
  e ciclos unificados em `gpu_engine`/`vram`; `PipeServer` encapsulando as instâncias overlapped
  do pipe do RTSS e `FrameTracker::push_pipe_frame`.
- Instalação, atualização e configuração: `install/exe.rs` concentra `Mode`, `PendingRestart`,
  `apply_update`, `remove_stale_old`, `stage_protected_new` e `validate_required_modules`;
  `update.rs` serializa fases de download e escrita via `ApplyPhase` (`Arc<Mutex<_>>` +
  `WritePhaseGuard`); `config::Store` encapsula a gravação assíncrona coalescente, rollback em
  falha e recarga por mtime.
- Controlador e tabelas da TUI: extraído `src/ui/view/controller.rs` (eventos puros -> `Effect`,
  executados por `LoopRuntime`), `TableOps`/`render_table` compartilhados entre Processos e GPU,
  `boxed_subject` para títulos com nomes literais de hardware/jogo e helpers unificados em
  `cpu`/`gpu`/`view`.

### Testes

- Novos testes unitários para `CheckedFile` (junction/hardlink/limite), `debug::Logger` (cooldown e
  teto), agregação AMD/Intel do PawnIO, política de reativação de `GpuInventory`, junções de
  processos em `vram`, descritores SDDL em `install/acl`, cancelamento/espera de `ApplyHandle`,
  controlador puro de UI e regressão de nomes literais em `pt-BR`.

## [1.4.9] - 2026-12-04

### Adicionado

- Catálogo de métricas (`src/catalog.rs`): um percurso único por snapshot, com chave estável,
  rótulo e formatador, usado pelo `--check`, pelo `--check --json`, pelo log de debug e pela
  contagem de falhas do rodapé. O `--check --json` ganha o campo `key` (ex.: `memory.standby`,
  `disk.3.free`), a mesma chave do `wintop-debug.log`; o campo `name` continua com o rótulo.
- `GLOSSARY.md` com os termos do domínio (snapshot, fonte, dispositivo, métrica, chave).
- `docs/adr/` com as decisões de arquitetura (ADR 0001: ciclo de vida do disco).
- `scripts/screenshots.ps1`: regenera as capturas de `docs/images/` a partir dos dados fixos dos
  testes da interface (navegador headless em 2× DPI), sem nada da máquina.

### Corrigido

- `--check` não mostrava a memória em standby e a modificada (que a interface e o log de debug
  já acompanhavam): uma falha nelas não aparecia no diagnóstico. A memória total e a em uso
  passam a ter linhas próprias.
- Com duas GPUs e as listas das threads rápida e lenta em ordens diferentes, a aba GPU e o
  rodapé juntavam os dados pela posição (podiam mostrar processos ou contar a falha de outra
  GPU). A junção agora é sempre pelo índice da GPU, e a dos discos sempre por número e modelo,
  numa regra única (`State::slow_of`, `State::disk_readings`).
- Estado neutro "no volume" (disco sem volume) aparecia em inglês na interface pt-BR. Um teste
  agora lê os fontes e falha se algum estado neutro fixo ficar sem tradução.

### Alterado

- Aba Sensores e mínimo/máximo da sessão saem de um percurso único (`sensors_tab::walk`) com
  identidade tipada (`SensorId`): a sessão não monta mais texto a cada coleta, e um sensor
  renomeado não perde o histórico em silêncio. Sem mudança visível.
- Preferências da interface (intervalo, tema, recolhimento do pool, caixa do jogo) num valor
  único (`Prefs`): gravar o `config.toml`, trocar intervalo e tema e avisar o motor da aba
  visível decorrem da comparação antes/depois de cada tecla ou clique, não de cada atalho. A
  visão do motor só é avisada quando muda (Sensores -> Geral não a reenvia).
- Cores trocáveis do tema numa tabela única (`theme::SLOTS`): nome, campo e validação do
  `[colors]` saem dela; o teste confere que cada cor está documentada no `config.toml`.
- Revisão de código com as regras de Rust idiomático (sem mudança visível na interface):
  motivos de métrica sem dado (`Missing`) em `Cow<'static, str>` (literais sem alocar a cada
  coleta), ordens atômicas mínimas e documentadas, um único helper para buffers `u64` vistos
  como bytes (5 blocos `unsafe` a menos), falta de acesso do SMART reconhecida por constante (não
  por substring), e as funções mais longas divididas (`--check`, threads do motor, GET do
  atualizador, laço de eventos).
- Cooldown de dependências: `cargo update` ignora versões publicadas há menos de 7 dias
  (`.cargo/config.toml`).

### Testes

- Teste de propriedade da comparação de versões do atualizador (oferta e barreira contra
  downgrade).

## [1.4.8] - 2026-12-01

### Adicionado

- Frame Generation cross-vendor via provider ETW `Intel-PresentMon`
  (`{ECAA4712-4644-442F-B94C-A32F6CF8A499}`): detecta FPS real e razão efetiva para **AMD FSR
  Frame Generation**, **Intel XeSS-FG** e **AMD AFMF** (além de DLSS/Reflex), com classificação
  por frame (`PresentFrameType`/`FlipFrameType`) e fallback por `AppSimulationStart` sem
  duplicar contagem quando o Reflex dispara junto. Validado ao vivo em D3D12 (STALKER 2: DLSS,
  FSR e XeSS-FG) e Vulkan (Indiana Jones).
- Documentação repaginada: `README.md` em inglês + `README.pt-BR.md`, screenshots em 2× DPI das
  quatro abas e nova suíte técnica em `docs/` (`benchmarks.md`, `architecture.md`,
  `configuration.md`, `metrics.md` e `divergences.md`).

### Corrigido

- Tabela de discos: membros do Storage Space (`└ dN`) agora ficam imediatamente abaixo do disco
  virtual, evitando que pendrives USB (com ou sem letra) apareçam entre o disco virtual e seus
  membros.
- Segurança: `curve25519-dalek` atualizado de `5.0.0` para `5.1.0` (`RUSTSEC-2026-0620`).

## [1.4.7] - 2026-11-28

### Alterado

- CI: o Inno Setup, se não vier na imagem, é baixado na versão 6.7.3 com SHA-256 e assinatura
  conferidos (`scripts/ensure-inno.ps1`), em vez do Chocolatey sem versão fixada.
- `src/install.rs` dividido em `src/install/` (ACL, tarefa e atalho, exe e módulos,
  desinstalação), sem mudança de comportamento.

### Corrigido

- Instalador: a caixa "Abrir o wintop" da tela final dava o erro 740 ("a operação requer
  elevação"), porque o Inno Setup roda essa caixa como o usuário sem elevação; agora o wintop é
  aberto pela tarefa agendada, como o atalho do Menu Iniciar (sem UAC).
- Coluna `free` em 80 colunas: o espaço livre abaixo de 10% substitui a capacidade (antes o
  alerta laranja sumia no terminal pequeno).
- Desinstalação: recusa com o wintop aberto (antes de remover qualquer coisa) e só apaga a
  entrada de "Aplicativos instalados" depois que a pasta saiu; se a pasta falhar, a
  desinstalação pode ser repetida por lá.
- Caixas modais de erro crítico do Windows desligadas (`SetErrorMode`): um cartão removido entre
  duas leituras não abre mais "não há disco na unidade" travando a coleta.
- Atualização automática: o pacote é recusado com entradas `..`, barra invertida, `:` ou nomes
  repetidos, e com um `wintop.exe` que não seja executável (defesa em profundidade; o zip já
  tem a assinatura conferida).
- Memória comprometida de 91 MB (em vez de ~35 MB) com a janela maximizada na abertura
  (`start_maximized`, o padrão): o `ShowWindow` síncrono na janela do conhost fazia o Windows
  comprometer ~54 MB no processo do wintop. Agora a maximização é pedida com
  `ShowWindowAsync`.

## [1.4.6] - 2026-11-27

### Adicionado

- Instalador `wintop-<versão>-setup.exe` (Inno Setup, português e inglês): instala em
  `C:\Program Files\wintop` pelo mesmo `--install` endurecido, instala o PawnIO se faltar
  (release oficial 2.2.0, SHA-256 conferido), oferece a página do RTSS e abre o wintop no fim.
  Gerado pelo `package.ps1` e publicado na release junto do zip, com atestado de procedência.
- `wintop --install` registra o wintop em "Aplicativos instalados"; desinstalar ali (ou
  `wintop --uninstall`) remove tudo, inclusive a pasta quando o comando roda a partir dela.
- Coluna `free` na tabela de discos: espaço livre somado dos volumes do disco, em laranja
  (cor `disk_low`, configurável em `[colors]`) abaixo de 10%; também no `--check`.

## [1.4.5] - 2026-11-27

### Adicionado

- Temperatura e potência de processadores Intel pelo PawnIO (módulo oficial `IntelMSR`, LGPL-2.1,
  em `modules/`): pacote, cada núcleo (lido com a thread presa no núcleo) a partir do TjMax e
  potência do pacote pelo RAPL. A caixa da CPU mostra o pacote e o núcleo mais quente; a aba
  Sensores, todos os núcleos.
- Opção `graph_symbols` (`auto`, `braille`, `block`) no `config.toml`.

### Corrigido

- Gráficos e barras como quadrados vazios no console clássico do Windows 10: a fonte padrão
  (Consolas) não tem braille e o conhost não faz fallback de fonte. Agora o wintop confere a
  fonte na abertura; sem braille, troca para uma fonte monoespaçada instalada que tenha (e
  restaura a original ao sair) ou, sem nenhuma, desenha com blocos.
- Discos USB (pendrives, leitores de cartão, pontes USB) sem falsas falhas: tipo de mídia não
  informado vira "n/a", a capacidade tenta a geometria e o `READ CAPACITY` quando
  `IOCTL_DISK_GET_LENGTH_INFO` é recusado (leitor sem cartão = "empty") e a temperatura de um
  disco USB sem SMART vira "n/a".

### Observação

- A atualização automática a partir da 1.4.4 ou anterior não copia o `IntelMSR.bin` (a lista de
  módulos é a da versão em uso). Em CPUs Intel, reinstalar pelo zip completo
  (`wintop --install`) ou extrair o zip de novo na pasta portátil.

## [1.4.4] - 2026-11-27

### Corrigido

- Alinhamento de buffers em chamadas Win32/NT (`memory`, `instance` e `win`), ordem de `Drop` e
  fechamento seguro do namespace privado de instância única, rejeição de seções file-backed em
  `SharedView` (evita falha SEH `EXCEPTION_IN_PAGE_ERROR`) e proteção `catch_unwind` nos callbacks
  FFI de ETW e console.
- Endurecimento de segurança no instalador, atualizador e leitores de arquivos: leitura segura dos
  módulos PawnIO (sem seguir reparse points, hardlinks ou caminhos não-locais), leitura anti-TOCTOU
  do próprio executável, `VerifiedZip` exigindo verificação ed25519 antes de `unpack`, bloqueio de
  downgrade e allowlist de hosts no atualizador, limpeza de variáveis de ambiente ao iniciar o RTSS
  e remoção de `CREATOR OWNER` na ACL da tarefa agendada.
- Percentual `(69%)` da barra de VRAM não é mais cortado no piso de terminal 80×24; modais de
  confirmação e atualização agora quebram linhas e ajustam altura automaticamente em telas estreitas.
- `Esc` no nível raiz não fecha mais o wintop acidentalmente (mantendo `q` e `Ctrl+C` para sair;
  `Esc` continua fechando modais, filtro e zoom).
- Movimentos simples de mouse (`Moved`) não acordam mais o laço principal em idle, reduzindo
  consumo de CPU; bracketed paste ativado para colar com segurança apenas no filtro (`/`).

### Alterado

- Desempenho e concorrência: eliminação de polling de 20 ms na coleta lenta (`WaitForSingleObject`),
  cálculo de 1%/0,1% lows em O(n) sem alocação no RTSS, `drain` em O(1) no ETW, pré-cálculo único
  por quadro na caixa da GPU (`PreparedGpu`), renderização direta de divisores/linhas e caminho sem
  alocação em `i18n::tr`.
- Usabilidade e acessibilidade: `Tab`/`Shift+Tab` ciclam entre as 4 abas, `End` rola até o fim em
  Sensores, janela de ajuda (`?`) rolável, rodapé indica `p resume` quando pausado, trilha distinta
  (`⣀`) e seleção invertida (`REVERSED`) sob `NO_COLOR`/tema `mono`, e sincronização de quadro
  (`BeginSynchronizedUpdate`/`EndSynchronizedUpdate`) com restauração do título da janela ao sair.
- CI e release: `cargo-audit` fixado por versão, verificação de integridade SHA-256 antes de assinar
  e publicar, `environment: release` no job de publicação e Dependabot semanal para GitHub Actions.

## [1.4.3] - 2026-11-26

### Adicionado

- Atalho `f` na aba Geral para ocultar ou mostrar a caixa de jogo (FPS e frametime), reaproveitando
  a área liberada para expandir os gráficos de CPU/GPU e a caixa de discos; o estado é salvo em
  `show_game` no `config.toml` e o ciclo de zoom (`z`) pula a caixa de jogo quando oculta.

## [1.4.2] - 2026-11-25

### Alterado

- Linha `clk` da GPU agora exibe `MHz` ao lado de cada contador (`gfx`, `SM`, `mem` e `video`) no
  mesmo padrão de potência e temperatura, removendo `(MHz)` do rótulo.
- Divisor `── memory ──` exibe apenas as especificações de hardware da RAM (sem `hw res`, mantido
  no `--check`).
- Cabeçalho da caixa de CPU atualizado para exibir núcleos físicos e threads (`N cores · M threads`
  / `N núcleos · M threads`), movendo a duração total do buffer de histórico (`history 16m40s`) para
  o rodapé ao lado da versão e consumo do wintop.

## [1.4.1] - 2026-11-25

### Adicionado

- Memória compartilhada da GPU (`shared`) dividida por categoria (`game`, `app`, `compositor`,
  `browser`, `system`, `kernel`, `free`) via `\GPU Process Memory(*)\Shared Usage` na mesma
  consulta PDH da VRAM, com barra segmentada em braille, legenda própria na caixa da GPU e entrada
  `GPU N shared by kind` no `--check`.

### Alterado

- Unidades padronizadas no formato completo (`B`/`KB`/`MB`/`GB`/`TB` e `GHz`) nas legendas de RAM
  e VRAM, tabela de discos e grade de clocks por núcleo da CPU (removendo abreviações `G`/`M`/`K`);
  unidade de clock da GPU movida para o cabeçalho `clk (MHz)`.
- Linha `phys` da VRAM posicionada antes de `session VRAM` na mesma linha (`phys ... │ session
  VRAM ...`) para comportar a legenda de `shared` sem consumir espaço extra dos gráficos da GPU.
- Gráfico espelhado de rede revertido para upload (`↑ send`) em cima e download (`↓ receive`)
  embaixo, com a cor de download fortalecida nos temas.
- Instalador (`--install`, `--uninstall` e abertura da cópia instalada) migrado de subprocesso
  `schtasks.exe` + XML temporário em disco para a API COM nativa `ITaskService`.

## [1.4.0] - 2026-11-25

### Adicionado

- Memória comprimida exibida na barra segmentada e na legenda da RAM (`compressed` com tamanho
  original estimado em `raw`, via `NtQuerySystemInformation` classe `109`), com cor configurável
  `ram_compressed` em `[colors]` nos 5 temas.
- Especificações de hardware da RAM no divisor `── memory ──` (geração, velocidade e slots
  ocupados via SMBIOS Type 17, além de memória reservada para hardware), pico de commit desde o
  boot (`boot peak`), paginação real em disco (`paging in/out/s`) e alerta silencioso de páginas
  defeituosas (`bad RAM pages > 0`).
- Versão atual do wintop exibida no rodapé (`wintop v1.4.0`) e suporte à variável de ambiente
  `NO_COLOR`.

### Alterado

- Coleta de memória migrada integralmente de PDH para chamadas diretas `NtQuerySystemInformation`
  (`80`, `18` e `2`), somada a leitura streaming sem alocações no PDH, cache de nomes de
  adaptadores de rede e pré-cálculo de cores fora dos laços de renderização dos widgets.
- Caixa da GPU compactada e sem espaços vazios: `drv` e `VBIOS` removidos da Visão geral
  (mantidos na aba Sensores e no `--check`), `PCIe` posicionado ao lado de `fans`, altura uniforme
  entre o gráfico principal e as engines, e `min · max` na mesma linha da porcentagem tanto em CPU
  quanto em GPU.
- Demarcação e alinhamento visual aprimorados: divisores verticais entre gráfico principal,
  núcleos/engines e termômetro; linhas de base sutis nos gráficos; bordas direitas alinhadas entre
  barras de RAM/commit/pagefile e VRAM/shared; `scale` em linha própria acima do gráfico espelhado
  de rede; hierarquia de cores semânticas refinada na Visão geral, tabelas e aba Sensores.
- Refatoração interna: RAII para `SecurityDescriptor`, `PdhError` tipado, snapshots imutáveis com
  `Arc`, controlador de UI puro com gravação assíncrona do `config.toml` e separação das abas em
  módulos dedicados.

### Corrigido

- Aba Sensores: correspondência de GPUs pelo índice real (`g.index`) em sistemas multi-GPU e
  tratamento consistente de temperaturas SMART em trocas de disco.
- Visão geral em terminais 80×24: prioridade de altura ajustada para exibir o primeiro disco em
  vez de ocultar toda a seção; texto neutro de GPUs sem NVML exibido em largura total abaixo das
  engines em vez de quebrar em colunas estreitas.
- Cor `fps_over` no tema padrão corrigida para `#60A5FA` (alinhada ao cabeçalho e ao gráfico de
  FPS), textos literais de hardware/usuário preservados sem tradução (`raw_text`) e traduções
  `pt-BR` faltantes completadas.

## [1.3.2] - 2026-11-24

### Corrigido

- CPU: erros transitórios de cálculo diferencial do PDH (`PDH 0x800007D6` / `PDH_CALC_NEGATIVE_DENOMINATOR`,
  `0x800007D7` e `0x800007D8`, que podem ocorrer numa coleta isolada durante ajustes de relógio ou
  delta negativo) agora repetem a última leitura válida por até 3 coletas seguidas (registrando em
  `wintop-debug.log`) em vez de piscar falha e zerar a grade de núcleos; se só `_Total` vier `NaN`,
  usa a média dos lógicos válidos.

## [1.3.1] - 2026-11-24

### Alterado

- Barras horizontais (`RAM`, `commit`, `pagefile`, `VRAM` e `shared`) convertidas de blocos sólidos
  (`■`) para braille (`⡇`/`⣿`, com trilha apagada em `dim`), alinhadas ao padrão visual dos
  gráficos e dos termômetros verticais.
- Caixa de rede invertida para mostrar download (`↓ receive`) na metade superior e upload
  (`↑ send`) na metade inferior, mantendo a mesma ordem no cabeçalho e na linha de taxas.

## [1.3.0] - 2026-11-24

### Adicionado

- Modo debug opcional no `config.toml` (`debug = false` por padrão, com recarga ao vivo):
  registra em `wintop-debug.log` (na pasta do config, via `userfile`, com rotação em 2 MiB para
  `.1`) transições de falha e recuperação das fontes, erros transitórios/tolerados (recusas do
  SMART na janela de tolerância, `NaN` de processadores lógicos no PDH, eventos descartados no
  ETW), pânicos isolados de coletores/threads e falhas silenciosas de config ou atualização.
- Termômetro vertical de temperatura à direita das caixas da CPU (`Tctl`) e da GPU (NVML), com
  limite de referência no topo, barra vertical em braille no gradiente do tema e leitura atual
  embaixo (oculto automaticamente em terminais estreitos ou GPUs sem NVML).
- RAM do jogo em foco destacada como categoria `game` na barra segmentada e na legenda da RAM
  (como na VRAM), coletada na thread lenta por `SystemProcessInformation` sem abrir o processo do
  jogo.
- Razão efetiva dinâmica `(Nx)` no frame generation (ex.: `2.5x` em MFG dinâmico), a partir da
  razão `apresentados / reais` no ETW quando diferente do multiplicador nominal.
- Cores semânticas configuráveis em `[colors]` (`accent`, `ok`, `warn`) em todos os 5 temas
  (mantendo o tema `mono` em tons de cinza exceto falhas) para destacar valores principais,
  estados saudáveis (`all OK`, `virt enabled`, `throttle none`, `SMART OK`, link conectado) e
  alertas (`throttle` ativo, temperaturas elevadas, limitado pela GPU).

### Alterado

- Caixa da GPU reorganizada no mesmo padrão da CPU + memória: gráfico, engines e dados da placa
  (`clk`, `temp`, `fans`, `PCIe`/`drv`/`VBIOS`) ficam separados da seção de VRAM (`VRAM`,
  legenda, `shared`, `phys`, `session VRAM`) por um divisor horizontal rotulado `── vram ──`, e os
  mini gráficos das engines (`copy`/3D, `encode`, `decode`, `mem act`) acompanham a largura dos
  núcleos da CPU com altura e espaçamento idênticos entre si (e linha de base sutil em `0%`), num
  balanço `56% / 44%` entre CPU e GPU.
- Gráficos de FPS e frametime continuam avançando no ritmo da UI mesmo no ocioso (sem jogo em
  foco), desenhando linha de base apagada enquanto o histórico anterior sai pela esquerda até `r`.
- Barra de `pagefile` alinhada no mesmo padrão de `RAM` e `commit`, mostrando `usado / total (%)`
  em bytes.
- Cor de `ram_modified` ajustada nos temas coloridos para se distinguir claramente da categoria
  `game` na barra da RAM.

### Corrigido

- SMART de SSDs SATA (`IOCTL_STORAGE_PREDICT_FAILURE` retornando `error 0x1F` /
  `ERROR_GEN_FAILURE` de forma intermitente): leitura de temperatura e `PredictFailure` unificadas
  num único IOCTL (eliminando a 2ª chamada imediata), checagem de estado de energia
  (`GetDevicePowerState`) estendida a SSDs SATA em DevSleep/D3, tentativas rápidas também para
  discos que falharam na descoberta inicial e reserva via `SMART_RCV_DRIVE_DATA` (`0x07C088`).

## [1.2.1] - 2026-11-22

A 1.2.0 não foi publicada (a tag existe, sem release): esta versão inclui tudo o que estava nela.

### Adicionado

- Primeira abertura de uma cópia não instalada: o wintop pergunta se deve instalar (cópia em
  Program Files com o atalho sem UAC, e abre a cópia instalada) ou rodar portátil na pasta, com o
  `config.toml` ao lado do executável. A pasta portátil pode ficar na raiz de um disco ou
  pendrive (`D:\wintop`) e ter qualquer dono; continua sem seguir links.
- Atualização automática: a cada abertura, consulta a última release no GitHub (sem API, pelo
  redirecionamento de `releases/latest`, via WinHTTP) e pergunta se deve atualizar; o zip só é
  usado com a assinatura ed25519 válida (chave pública embutida) e na versão anunciada, e só o
  executável e os módulos saem dele (lidos na memória). Depois da troca, o wintop reabre no
  mesmo console, com o executável novo travado e conferido até o reinício (na cópia portátil,
  a pasta é do usuário). Opção `check_updates` no `config.toml`.
- FPS por ETW (a lógica do PresentMon, enxuta): DXGI `Present_Start` do jogo com filtro de
  PID, frametime exato também para jogos abertos antes do wintop ("ETW: exact"). O pipe do RTSS
  e a Shared Memory ficam de reserva (Vulkan, OpenGL, D3D9 ou ETW indisponível); o RTSS continua
  escolhendo o jogo e dando API, resolução e tempo de GPU.
- Frame generation (DLSS FG): pelos marcadores Reflex do `PCLStatsTraceLoggingProvider`, o
  cabeçalho do gráfico mostra "FPS 190 · real 47 (4x)" e os frames reais aparecem em tom escuro
  dentro do gráfico de FPS. `--check` informa a sessão ETW e o FPS real.
- `fps_probe --fg N` imita um jogo com frame gen Nx (marcadores do Reflex) para os testes.
- Releases com `<zip>.sig` (assinatura ed25519 feita no workflow, conferida antes de anexar).

### Corrigido

- CPU: um processador lógico sem dado válido numa coleta do PDH saía da lista; uso, kernel e
  clock por lógico ficavam com tamanhos diferentes (falha piscando) e a grade de gráficos da CPU
  era recriada, perdendo o histórico. Agora ele mantém a posição com o último valor válido.
- Temperatura e saúde de SSD SATA que recusa a consulta SMART em economia de energia: o último
  valor bom fica por até 10 minutos (antes, ~30 s) e uma consulta recusada não apaga o "OK" da
  saúde; só sem nenhuma leitura boa nesse prazo a falha aparece.

## [1.1.1] - 2026-11-22

### Alterado

- Gradiente do tema padrão: #1E1B4B embaixo, #7E57C2 no meio, #FF8A65 no alto. Atividade
  pequena nos gráficos de uma linha e as porcentagens das tabelas continuam legíveis no fundo.
- Cores do jogo no tema padrão: FPS #108981, frametime #8386F1, picos do frametime #FF8A65
  (cor nova `frametime_spike` em `[colors]`; nos outros temas, a cor de falha).
- Gráfico de FPS com teto na taxa de atualização do monitor principal (relida a cada 10 s);
  acima dela a coluna fica #1E1B4B e abaixo de 30 FPS, #FF8A65 (cores `fps_over` e `fps_low`).
- Caixa da GPU no estilo da caixa da CPU: valor e engine no alto do gráfico com o mínimo e o
  máximo embaixo; ao lado, uma grade de mini gráficos (com o gradiente) com o 3D, ou a engine
  mais usada fora o 3D e o vídeo quando o 3D já está no gráfico principal, mais encoder, decoder
  e atividade da memória; temperatura, potência e clock com o máximo da sessão ao lado do
  valor e a VRAM numa linha "session VRAM" (como a "session RAM").
- A consulta `\GPU Engine(*)` da thread rápida vale para todas as GPUs (antes só sem NVML),
  para a engine fora o 3D e o vídeo (~1 ms por coleta); nova linha no `--check`.
- A caixa do jogo tem a mesma altura antes e depois do primeiro jogo (o layout não pula).
- Rede: os gráficos ocupam a altura toda da caixa, e uma linha de base apagada mostra o eixo
  com a placa parada.

## [1.1.0] - 2026-11-22

### Adicionado

- Várias GPUs: a tecla `g` troca a GPU das abas Geral e GPU; a aba Sensores e o `--check`
  mostram todas.
- GPUs sem NVML (AMD, Intel, ou NVIDIA com o NVML em falha): nome, driver, uso, encoder,
  decoder e VRAM pelo DXGI e pelos contadores do Windows (mesma conta do Gerenciador de
  Tarefas); os campos só do NVML aparecem numa linha com o motivo.
- Idioma da interface: `language = "pt-BR"` no `config.toml` (português do Brasil, com vírgula
  decimal); `en-US` continua o padrão.
- Aba GPU com ordenação por coluna (`←`/`→`, `i`) e filtro (`/`), como a aba Processos.
- Pausa da tela (`p` ou Espaço), com aviso visível; a coleta continua.
- Ajuda na tela (`?`), com as teclas e as siglas.
- Aba Processos: árvore de processos pais e filhos (`e`) e encerrar o processo selecionado
  (`Del`), com confirmação.
- Mouse: clique nas abas, nas linhas e nos cabeçalhos (ordena); rodinha rola as listas (opção
  `mouse` no config).
- Aba Geral: ampliar uma caixa para a aba inteira (`z`); aba Sensores com rolagem quando não
  cabe.
- Discos: IOPS, fila e alerta de falha prevista do SMART (sem acordar HDD em repouso). Rede:
  erros de pacote.
- CPU: clock por núcleo na grade e pico e média na linha de velocidade.
- `config.toml` ao vivo (mudanças valem em até 2 s, inclusive a lista de apps ignorados do
  RTSS), limite de alerta do frametime (`frametime_alert_ms`) e unidade da rede (`net_unit`).
- `--check`: auditoria das permissões das pastas do RTSS, do PawnIO e da cópia instalada, e saída
  `--json`. `--install` atualiza a cópia instalada mesmo com o wintop aberto.
- Console clássico maximizado ao abrir (`start_maximized`) e título na janela; ícone do
  programa.
- CI: pacote em toda execução, fuzz longo semanal e snapshots em 120x30.

### Alterado

- Abas Processos e GPU: a seleção fica na linha (os processos mudam embaixo dela) em vez de
  seguir o processo, que fazia a lista pular a cada reordenação por CPU.
- Instância única num namespace privado de Administradores: um processo sem elevação não
  consegue mais impedir o wintop de abrir.
- Aba Geral: CPU e memória num bloco só, rede compacta, gráficos com o gradiente lavanda,
  violeta e índigo, e várias melhorias de legibilidade (nada cortado em terminais pequenos;
  barra do topo e rodapé encolhem por prioridade).
- Leituras de arrays do PDH reaproveitam o buffer entre as coletas (menos alocações).

## [1.0.0] - 2026-11-21

Primeira versão.

### Adicionado

- Interface em terminal no estilo do btop, com quatro abas:
  - **Geral:** uso de CPU (total e por núcleo, com a parte do kernel), temperatura (Tctl e CCD)
    e potência do processador, RAM por composição e memória confirmada, discos (atividade,
    leitura e escrita, resposta média, temperatura, membros de Storage Spaces), rede por placa,
    GPU (engine mais usada, temperatura, potência, clocks, PCIe) e VRAM por categoria, FPS,
    frametime e lows (1% e 0,1%) do jogo em foco, com mínimos e máximos da sessão (`r`).
  - **Processos:** lista sem abrir nenhum processo, com ordem, filtro e seleção estável.
  - **GPU:** uso de engine e VRAM por processo; runtimes de GPU sob demanda (`Enter`), nunca em
    aplicativos com o hook do RTSS.
  - **Sensores:** todas as leituras físicas (temperaturas, potências, clocks, ventoinhas) numa
    tabela, com mínimo e máximo.
- Fontes: APIs nativas do Windows (sem WMI), NVML para a GPU NVIDIA, PawnIO para a CPU AMD
  (módulo LGPL em arquivo separado), RTSS para FPS (pipe de frametime exato; modo aproximado
  pela Shared Memory quando o jogo abriu antes do wintop). Temperatura de disco nativa (NVMe) ou
  SMART (SATA), sem acordar HDD em repouso.
- Intervalo de atualização ajustável com `+` e `-` (passos de 100 ms), valendo na hora.
- `wintop --check`: diagnóstico de todas as métricas, sem interface.
- `%APPDATA%\wintop\config.toml`: intervalo, tema (`t`: default, nord, gruvbox, dracula, mono),
  cores avulsas, recolhimento do Storage Space, aplicativos que não são jogos; regravado
  preservando os comentários.
- `wintop --install` / `--uninstall`: cópia para `C:\Program Files\wintop` e atalho no Menu
  Iniciar que abre o wintop elevado sem a janela do UAC (tarefa agendada).
- Instância única por sessão; parada limpa com `q`, `Esc`, Ctrl+C, Ctrl+Break ou fechando a
  janela.
- Consumo medido do próprio wintop (fica abaixo de 0,1% de CPU somando o terminal, ~26 MB).

### Segurança

- Processo elevado endurecido: DLLs só de System32 (inclusive as importações estáticas), exceto
  a `PawnIOLib.dll`, carregada por caminho absoluto da instalação do PawnIO (HKLM); caminhos do
  registro só locais e sem expansão, Shared Memory só leitura e com limites, pipe do
  RTSS com DACL própria e tetos de memória, arquivos do usuário sem seguir links nem
  redirecionamentos, instalação recusada se um usuário sem elevação puder alterar a pasta.
- Anticheat: nenhum processo é aberto para leitura automaticamente; os runtimes de GPU só são
  lidos sob demanda (`Enter`), nunca em processos com o hook do RTSS ou recém-iniciados, e
  acesso negado aparece como "protected".
- Parsers de dados externos cobertos por fuzz (milhões de entradas, com checagem de overflow).
