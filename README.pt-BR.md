<div align="center">
  <img src="docs/images/logo.png" alt="Logo do wintop" width="84" height="84" />
  <h1>wintop</h1>
  <p><strong>Monitor de sistema em terminal para Windows, escrito em Rust, que reúne o Gerenciador de Tarefas e os gráficos do MSI Afterburner numa única tela.</strong></p>

  <p>
    <a href="https://github.com/Guilherme-Weber/wintop/releases/latest"><img src="https://img.shields.io/github/v/release/Guilherme-Weber/wintop?style=flat-square" alt="Última versão" /></a>
    <a href="https://github.com/Guilherme-Weber/wintop/actions/workflows/ci.yml"><img src="https://img.shields.io/github/actions/workflow/status/Guilherme-Weber/wintop/ci.yml?branch=main&style=flat-square&label=CI" alt="Status da CI" /></a>
    <a href="LICENSE"><img src="https://img.shields.io/github/license/Guilherme-Weber/wintop?style=flat-square" alt="Licença MIT" /></a>
    <img src="https://img.shields.io/badge/platform-Windows%2010%2F11%20x64-0078D4?style=flat-square" alt="Windows 10/11 x64" />
    <img src="https://img.shields.io/badge/rust-1.100%2B-orange?style=flat-square" alt="Rust 1.100+" />
  </p>

  <p>
    <a href="README.md">English</a> · <strong>Português (Brasil)</strong>
  </p>
</div>

<p align="center">
  <img src="docs/images/overview.png" alt="Aba Overview do wintop mostrando CPU, RAM, GPU, VRAM, discos, rede e FPS ao vivo via ETW com DLSS Frame Generation 4x" width="100%" />
</p>

O `wintop` concentra num único executável nativo de 4,16 MiB o uso de CPU por thread, temperatura e potência de processadores AMD e Intel, detalhamento de RAM comprimida, I/O e temperatura de cada disco (incluindo Windows Storage Spaces), gráfico espelhado de rede com detalhes de Wi-Fi, telemetria nativa de GPU NVIDIA (NVML) e AMD (ADLX + ADL2), VRAM unificada para APUs, status de bateria em notebooks, VRAM por processo e FPS/frametime de jogos com DLSS, FSR e XeSS Frame Generation.

Todas as métricas seguem uma regra direta: aberto como administrador, nada falha em silêncio. Uma fonte com problema aparece em vermelho com a causa exata; estados vazios esperados (como um HDD em repouso ou placa de rede desconectada) aparecem em cinza.

<details>
<summary><strong>Mais capturas de tela: Processos, detalhe do processo, GPU por processo, Sensores, Eventos e Opções</strong></summary>

<p><strong>Aba Processos:</strong> a caixa CPU + memória da aba Geral sobre a tabela (gráficos, grade por núcleo, clocks, temperaturas, potência e a memória detalhada) quando a janela tem pelo menos 37 linhas, listagem sem abrir handles via <code>SystemFullProcessInformation</code> (classe 148) com colunas <code>User</code>, <code>Disk</code> real e <code>Caminho</code> do executável, árvore de processos (<code>e</code>), filtro ao vivo (<code>/</code>), painel de detalhe com minigráficos de CPU/RAM e linha de comando sob demanda (<code>Enter</code>), balões de afinidade de CPU em grade (<code>a</code>) e prioridade (<code>n</code>) para o processo ou toda a árvore, pasta do executável no Explorer (<code>o</code>) e encerramento com confirmação (<code>Del</code>).</p>
<p><img src="docs/images/processes.png" alt="Aba Processos do wintop" width="100%" /></p>

<p><strong>Detalhe do processo (<code>Enter</code>):</strong> caminho, usuário, sessão, processo pai, horário de início, CPU e memória com minigráficos ao vivo, I/O real de disco e os sockets TCP e UDP do processo, tudo sem abrir o processo; a linha de comando só é lida ao apertar <code>c</code>, e nunca no jogo em execução ou num app com hook do RTSS.</p>
<p><img src="docs/images/process-detail.png" alt="Detalhe do processo no wintop" width="100%" /></p>

<p><strong>Aba GPU:</strong> a caixa GPU + VRAM da aba Geral sobre a tabela (gráfico de uso, engines, clocks, temperatura e margem térmica, potência, fans, PCIe e VRAM por categoria) quando a janela tem pelo menos 37 linhas, VRAM local, compartilhada e paginada por processo, carga por engine e detecção sob demanda de runtimes (<code>Enter</code>, ignorada em jogos com hook do RTSS).</p>
<p><img src="docs/images/gpu.png" alt="Aba GPU do wintop" width="100%" /></p>

<p><strong>Aba Sensores:</strong> atual, mínimo e máximo da sessão para CPU, todas as GPUs e todos os discos (incluindo status SMART), além de gráficos temporais de até 1 hora para todas as temperaturas medidas (<code>z</code> amplia).</p>
<p><img src="docs/images/sensors.png" alt="Aba Sensores do wintop" width="100%" /></p>

<p><strong>Aba Eventos:</strong> as últimas 200 transições da sessão (throttle da GPU, alertas de temperatura de CPU e GPU, início e fim de jogo, quedas de FPS, falha prevista pelo SMART, pouco espaço em disco), filtradas por categoria com <code>←</code>/<code>→</code>; os limites ficam no menu de Opções.</p>
<p><img src="docs/images/events.png" alt="Aba Eventos do wintop" width="100%" /></p>

<p><strong>Menu de Opções (<code>F2</code>):</strong> ajustes de interface, Geral, Processos, alertas e atualizações, aplicados na hora e salvos no <code>config.toml</code> mantendo os comentários.</p>
<p><img src="docs/images/options.png" alt="Menu de Opções do wintop" width="100%" /></p>

</details>

## Por que o wintop

Acompanhar um PC Windows em uso ou em jogos normalmente exige deixar o Gerenciador de Tarefas aberto para discos e VRAM do WDDM, o MSI Afterburner ou o HWiNFO para temperaturas e gráficos de frame, e outra ferramenta para processos na GPU. O `wintop` junta essas visões com média medida de `0,050%` de CPU ao longo de 3 horas de uso contínuo.

| Recurso | `wintop` | Gerenciador de Tarefas | MSI Afterburner + RTSS | TUIs multiplataforma |
| --- | --- | --- | --- | --- |
| Gráficos de CPU por thread + parcela de kernel | Sim | Gráfico sem divisão de kernel na grade | Faixa de gráficos | Sim |
| Temperatura e potência da CPU (AMD SMN / Intel MSR) | Sim (via PawnIO) | Não | Sim (driver de kernel próprio) | Parcial / WMI |
| RAM detalhada (em uso, comprimida + original, modificada, standby, SMBIOS) | Sim | Parcial (sem estimativa descomprimida) | Apenas total | Básico |
| Temperatura de discos (NVMe + SMART) sem acordar HDD em repouso | Sim | Não | Não | Raro |
| Agrupamento de membros do Storage Spaces e temperatura máxima | Sim | Apenas disco virtual | Não | Não |
| VRAM dedicada e compartilhada por categoria (`game`, `app`, `browser`, `compositor`) | Sim | Apenas totais da placa | Apenas total | Não |
| VRAM e uso por engine por processo + runtimes sob demanda | Sim | Colunas básicas | Não | Não |
| FPS exato, frametime, 1%/0,1% lows e FPS real com Frame Gen (DLSS, FSR, XeSS) | Sim (ETW + RTSS) | Não | Sim (com OSD/hooks) | Não |

## Desempenho medido e segurança

Os números abaixo foram medidos num AMD Ryzen 7 5700X3D (16 threads), NVIDIA RTX 5070 Ti, 9 discos, Windows 11 x64 (intervalo de 1000 ms). As medições por versão, latências por coletor, checagens com cargas sintéticas e comandos para reproduzir estão em [docs/benchmarks.md](docs/benchmarks.md).

- **Consumo de CPU:** média de `0,050%` da CPU do sistema para o `wintop.exe` em 3,07 horas contínuas (`0,075%` `wintop.exe` + `0,296%` `conhost.exe` numa janela ao vivo de 30 s; `0,06%–0,10%` combinados no Windows Terminal em tela cheia).
- **Memória:** `12,4 MiB` de working set e `38,8 MiB` de commit privado após 3 horas (`nvml.dll` responde por ~26 MiB; trocar o PDH de disco por `IOCTL_DISK_PERFORMANCE` economizou ~54 MiB).
- **Seguro para anticheats:** a listagem de processos usa uma única chamada `NtQuerySystemInformation` (`SystemFullProcessInformation`, classe 148) e a inspeção de sockets TCP/UDP por processo usa `GetExtendedTcpTable`/`GetExtendedUdpTable`, ambas sem abrir handles de processo; a inspeção sob demanda de runtimes da GPU e a leitura da linha de comando recusam abrir o jogo ativo ou qualquer PID com o hook do RTSS. A afinidade e a prioridade nunca leem a memória do processo (o mesmo acesso do Gerenciador de Tarefas) e por isso também funcionam em jogos; se o anticheat negar o acesso, o processo aparece como `protected`. Abrir o local do arquivo (`o`) pega o caminho do executável no kernel pelo PID, sem abrir o processo.
- **Execução elevada endurecida:** carregamento de DLLs travado em `System32`, instalação em `<Program Files>\wintop` com verificação de ACL por lista branca e tarefa agendada via COM `ITaskService` sem UAC abrindo a TUI num Windows Terminal portátil enxuto e travado (sem abas, `Settings.Editor.dll` removida, item `Settings` da barra de título removido em runtime, URLs e atalhos de escape desabilitados), fronteira anti-symlink/junction para arquivos do usuário e atualização automática assinada com Ed25519. Detalhes em [docs/architecture.md](docs/architecture.md).
- **Parsers verificados:** 447 testes na biblioteca (420 ativos + 27 ignorados: integração em hardware e o gerador das capturas), 15 testes nos `examples/` e 24 alvos de fuzzing executados por 2.000.000 de iterações cada com checagem de overflow ativada (mais execução semanal no Miri).

## Instalação

### Instalador (recomendado)

Baixe o `wintop-<versão>-setup.exe` na página de [Releases do GitHub](https://github.com/Guilherme-Weber/wintop/releases/latest) e execute. O assistente (em português ou inglês, conforme o Windows):

1. Instala em `C:\Program Files\wintop` e cria um atalho no Menu Iniciar que abre o programa elevado sem janela do UAC (via tarefa agendada validada por ACL).
2. Instala o [PawnIO](https://pawnio.eu) se ainda não estiver instalado (marcado por padrão; baixa a versão oficial fixada e confere o SHA-256 antes de executar).
3. Opcionalmente abre a página de download do [RTSS](https://www.guru3d.com/download/rtss-rivatuner-statistics-server-download/) (desmarcado por padrão; o RTSS não pode ser redistribuído).

A desinstalação fica em **Configurações > Aplicativos > Aplicativos instalados** ou pelo comando `wintop --uninstall` (o `config.toml` do usuário é mantido). Rodar o instalador de uma versão nova atualiza a cópia instalada mesmo com o `wintop` aberto.

### Pacote portátil (ZIP)

Baixe o `wintop-<versão>-windows-x64.zip` em [Releases do GitHub](https://github.com/Guilherme-Weber/wintop/releases/latest), extraia e abra o `wintop.exe`. Na primeira abertura, o `wintop` pergunta como rodar:

- **Install:** copia para `C:\Program Files\wintop`, registra em Aplicativos instalados, cria o atalho sem UAC no Menu Iniciar e abre a cópia instalada (equivale a `wintop --install`).
- **Portable:** roda da própria pasta gravando `config.toml` ao lado do `wintop.exe`. Mantenha as pastas `modules` e `terminal` junto do executável.

### Atualização automática e verificação do download

A cada abertura, o `wintop` consulta a última release no GitHub numa thread separada (desligável com `check_updates = false`). Havendo versão nova, teclar `y` baixa o ZIP, confere a assinatura Ed25519 (`.zip.sig`) com a chave pública embutida no executável, troca `wintop.exe`, `modules/` e `terminal/` (quando atualizado) e reinicia o programa.

> [!NOTE]
> O `wintop.exe` não possui certificado Authenticode, então o Windows SmartScreen pode exibir aviso de editor desconhecido. Confira o pacote baixado antes de executar:

<details>
<summary><strong>Conferir hash SHA-256 e atestado de compilação do GitHub</strong></summary>

```powershell
# Comparar o SHA-256 com o arquivo .sha256 anexado na release
(Get-FileHash wintop-<versão>-windows-x64.zip -Algorithm SHA256).Hash

# Conferir procedência gerada pelo GitHub Actions (exige GitHub CLI)
gh attestation verify wintop-<versão>-windows-x64.zip -R Guilherme-Weber/wintop
```

O ZIP da release é reproduzível a partir do código: rodar `.\scripts\package.ps1` na tag da versão gera a mesma estrutura de pacote.

</details>

## Requisitos e suporte de hardware

| Componente | Requisito | Observações |
| --- | --- | --- |
| Sistema operacional | Windows 10 ou 11 (64 bits) | Exige elevação de administrador (manifesto `requireAdministrator`). |
| GPU (NVIDIA) | Driver NVIDIA recente (`nvml.dll`) | Telemetria completa via NVML + WDDM PDH (uso, clocks, potência, fans, PCIe, VRAM física, dedicada e compartilhada). |
| GPU (AMD) | Driver AMD Adrenalin recente (`amdadlx64.dll` + `atiadlxx.dll`) | Telemetria nativa via ADLX + ADL2 + PnP + WDDM PDH (uso, clocks, vídeo VCN, temperatura, potência / pacote APU, fans, link PCIe, limitação, VRAM unificada e `codec` em APUs, e aba GPU adaptada para UMA). Sem ADLX, usa fallback DXGI + PDH. |
| GPU (Intel / fallback) | Driver WDDM (DXGI + PDH) | Nome, driver, uso de GPU %, encode/decode %, VRAM dedicada e compartilhada e aba GPU por processo. Tecla `g` alterna entre GPUs. |
| Sensores de CPU | [PawnIO](https://pawnio.eu) (`winget install namazso.PawnIO`) | AMD Ryzen (Tctl e potência em 17h–1Ah; CCD validado no Zen 3 Vermeer; APU monolítica validada no Zen 3+ Rembrandt) e Intel Core/Xeon (pacote, cada núcleo e potência RAPL). |
| FPS / frametime de jogos | [RTSS](https://www.guru3d.com/download/rtss-rivatuner-statistics-server-download/) (opcional) | Identifica o jogo em primeiro plano (API, resolução, tempo de GPU) e fornece fallback via pipe. Frames D3D10–12 e FPS real de DLSS, FSR e XeSS Frame Gen vêm do ETW do Windows. |
| Terminal host | Windows Terminal portátil embutido (`terminal\`) | Incluído no instalador (~8 MB) e no ZIP portátil (~11,4 MB) com isolamento `.portable`, Cascadia Mono, barra de título padrão do Windows sem abas e configurações travadas (sem mexer no Windows Terminal instalado do usuário). Comandos CLI (`--check`, `--json`) rodam em qualquer terminal. |

## Uso

### Comandos de terminal

```powershell
wintop                  # Abre a interface TUI
wintop --check          # Diagnostica todas as fontes sem abrir a interface
wintop --check --json   # Mesmo relatório em JSON, uma entrada por métrica com chave estável (ex.: memory.standby)
wintop --install        # Instala em C:\Program Files\wintop com atalho sem UAC
wintop --uninstall      # Remove tarefa agendada, atalho, entrada em Aplicativos e arquivos
wintop --version        # Exibe a versão
```

### Controles principais

| Tecla / entrada | Ação |
| --- | --- |
| `1`–`5` ou `Tab` / `Shift+Tab` | Alterna abas: **Geral**, **Processos**, **GPU**, **Sensores**, **Eventos** |
| `+` / `-` | Ajusta o intervalo de atualização (passos de 100 ms, salvo no `config.toml`) |
| `p` ou `Espaço` | Pausa ou retoma a atualização da tela |
| `F2` | Abrir ou fechar o menu interativo de **Opções** (também clicável em `[F2 Opções]` na barra de abas; salvo no `config.toml`) |
| `z` / `f` / `w` | Geral/Sensores: ampliar painel ou gráficos de temp. / ocultar caixa de jogo / alternar janela dos gráficos na Geral |
| `r` / `g` | Zerar mínimos, máximos e histórico de temp. / alternar GPU ativa |
| `↑↓` `←→` `i` `/` | Abas Processos e GPU: selecionar linha, mudar coluna de ordem, inverter ordem, filtrar por nome ou PID |
| `e` / `a` / `n` / `o` / `Del` / `Enter` | Processos: visão em árvore / grade de afinidade / prioridade (processo ou árvore) / abrir o local do arquivo / encerrar / painel de detalhe (sockets TCP/UDP com `r` para atualizar, linha de comando sob demanda em `c`); GPU: runtimes sob demanda |
| Mouse | Clicar abas, `[F2 Opções]`, linhas e cabeçalhos; rolar listas (`Shift+arrastar` seleciona texto) |
| `?` / `q` ou `Ctrl+C` | Abrir ajuda / sair |

## Configuração

O `wintop` cria um `config.toml` comentado na primeira execução (`%APPDATA%\wintop\config.toml` na cópia instalada, ou ao lado do `wintop.exe` na cópia portátil). Edições manuais são aplicadas em poucos segundos sem reiniciar:

```toml
interval_ms = 1000         # 100..10000 ms
theme = "default"          # default, nord, gruvbox, dracula, mono (respeita NO_COLOR)
language = "pt-BR"         # en-US (padrão) ou pt-BR
show_game = true           # Caixa de jogo na Overview (tecla: f)
fold_pool = "auto"         # Membros do Storage Space: auto, fold, expand (F2 Opções)
graph_symbols = "auto"     # auto (sixel quando suportado), sixel, braille, block
color_usage_pct = true     # colore os % de uso com o gradiente dos gráficos
check_updates = true       # Busca de atualização verificada por Ed25519
```

Consulte o [guia de configuração e controles](docs/pt-BR/configuration.md) para todas as chaves, `[rtss] ignored`, cores personalizadas em `[colors]` e atalhos completos.

## Documentação

O guia de uso está em português em [docs/pt-BR/configuration.md](docs/pt-BR/configuration.md). A documentação técnica detalhada está em inglês na pasta `docs/`:

| Documento | Conteúdo |
| --- | --- |
| [docs/benchmarks.md](docs/benchmarks.md) | Consumo medido de CPU/RAM, latência por coletor, precisão contra cargas conhecidas e fuzzing |
| [docs/architecture.md](docs/architecture.md) | Motor de três threads, pipeline ETW/RTSS, regras anti-anticheat e modelo de segurança elevado |
| [docs/configuration.md](docs/configuration.md) | Referência completa de `config.toml`, temas, chaves `[colors]`, CLI e atalhos de teclado/mouse ([em português](docs/pt-BR/configuration.md)) |
| [docs/metrics.md](docs/metrics.md) | Inventário fechado de métricas, APIs/registradores do Windows, estados neutros e validação em hardware |
| [docs/divergences.md](docs/divergences.md) | Divergências diagnosticadas frente ao Gerenciador de Tarefas, Afterburner, HWiNFO e `nvidia-smi` |
| [docs/spikes/](docs/spikes/stage0-feasibility.md) | Registros históricos dos spikes de viabilidade da Etapa 0 e de DLSS Frame Generation via ETW |
| [docs/adr/](docs/adr/README.md) | Registros de decisões de arquitetura: o contexto de cada decisão e quando revê-la |
| [CONTRIBUTING.md](CONTRIBUTING.md) | Ambiente, verificações antes de cada commit, regras de uma mudança e passos da release |
| [SECURITY.md](SECURITY.md) | Versões suportadas, escopo do modelo de ameaça e reporte privado de vulnerabilidades |
| [CHANGELOG.pt-BR.md](CHANGELOG.pt-BR.md) | Histórico completo de versões ([em inglês](CHANGELOG.md)) |

## Compilação a partir do código

A versão do Rust é fixada em [rust-toolchain.toml](rust-toolchain.toml). O fluxo completo (verificações antes de cada commit, script de regressão, regras de uma mudança) está em [CONTRIBUTING.md](CONTRIBUTING.md), em inglês.

```powershell
cargo build --release
cargo clippy --all-targets --locked -- -D warnings
cargo test --locked
```

Os testes unitários rodam num terminal comum porque o manifesto `requireAdministrator` vai apenas no binário `wintop` (`[[bin]] test = false`). Os dois testes de dono de ACL em `install::tests`, o de instância única em `instance::tests` e os spikes em `examples/` exigem um terminal elevado:

```powershell
cargo run --example spike_pawnio
cargo run --example spike_discos
cargo run --example spike_nvml
cargo run --example spike_rtss 60
```

Empacotamento, fuzz longo e teste de longa duração:

```powershell
.\scripts\package.ps1                                                       # ZIP + instalador Inno Setup em dist\
$env:WINTOP_FUZZ_ITERS = 2000000; cargo test --profile fuzz --locked fuzz_  # 2M iterações por parser
.\scripts\soak.ps1 -Hours 8                                                 # Terminal elevado com wintop aberto
```

## Licença

O `wintop` é distribuído sob a [licença MIT](LICENSE). Os módulos assinados do PawnIO (`modules/AMDFamily17.bin` e `modules/IntelMSR.bin`) pertencem ao projeto PawnIO.Modules e são distribuídos em arquivos separados sob a **LGPL-2.1**, junto com seu código-fonte (detalhes em [modules/README.md](modules/README.md)).
