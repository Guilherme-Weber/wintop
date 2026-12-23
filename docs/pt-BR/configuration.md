# Referência de configuração e controles

[English](../configuration.md) · **Português (Brasil)**

O `wintop` guarda a configuração num único arquivo TOML, gerado com comentários na primeira execução. O que você muda dentro da interface (intervalo, tema, recolhimento do pool, caixa do jogo) é gravado de volta automaticamente, preservando os seus comentários e a formatação. Edições feitas à mão no arquivo valem em poucos segundos, sem reiniciar o `wintop`.

Se o arquivo tiver um erro de sintaxe, o `wintop` abre com os padrões, mostra um aviso no rodapé e não mexe no arquivo, para que nenhuma edição se perca.

## Onde fica o arquivo

| Modo | Caminho |
| --- | --- |
| Instalado (`--install` ou `setup.exe`) | `%APPDATA%\wintop\config.toml` |
| Portátil (ZIP com o `config.toml` ao lado do `wintop.exe`) | `<pasta_do_wintop>\config.toml` |

O log de depuração (com `debug = true`) é gravado como `wintop-debug.log` na mesma pasta do `config.toml` e é rotacionado em 2 MiB (`wintop-debug.log.1`).

## Chaves de configuração

| Chave | Tipo | Padrão | Faixa ou valores | Descrição |
| --- | --- | --- | --- | --- |
| `interval_ms` | inteiro | `1000` | `100` a `10000` (passos de 100 ms) | Intervalo da coleta principal e da atualização da tela. Muda na hora com `+` / `-`. |
| `theme` | texto | `"default"` | `"default"`, `"nord"`, `"gruvbox"`, `"dracula"`, `"mono"` | Paleta de cores. Troca na hora pelo menu de Opções (`F2`). |
| `fold_pool` | texto | `"auto"` | `"auto"`, `"fold"`, `"expand"` | Membros do Storage Space na tabela de discos (`auto` recolhe quando há mais de 12 discos). Troca na hora pelo menu de Opções (`F2`). |
| `show_game` | booleano | `true` | `true`, `false` | Mostra ou esconde a caixa do jogo (FPS e frametime) na aba Geral. Alterna na hora com `f`. |
| `frametime_alert_ms` | decimal | `33.3` | `4.0` a `1000.0` | Limite do frametime (ms) acima do qual os picos aparecem na cor `frametime_spike` (`33.3` ms = abaixo de 30 FPS). |
| `net_unit` | texto | `"bits"` | `"bits"`, `"bytes"` | Unidade da rede (`bits` como no Gerenciador de Tarefas; `bytes` mostra B/s, KB/s, MB/s). |
| `mouse` | booleano | `true` | `true`, `false` | Liga cliques nas abas, linhas e cabeçalhos de ordenação, e a rodinha. Segure `Shift` ao arrastar para selecionar texto. |
| `start_maximized` | booleano | `true` | `true`, `false` | Maximiza a janela do Windows Terminal portátil próprio do `wintop` (ou fallback no `conhost`) na abertura (`ShowWindowAsync`). Não redimensiona outras janelas do Windows Terminal. |
| `remember_window` | booleano | `true` | `true`, `false` | Reabre a janela do Windows Terminal portátil no monitor e na posição que ela tinha quando o `wintop` fechou (maximizada nesse monitor com `start_maximized`). Uma posição num monitor que não está mais conectado é ignorada. |
| `window_rect` | lista | (nenhum) | `[esquerda, topo, direita, base]` | Último retângulo da janela restaurada, atualizado pelo `wintop` a cada 2 s enquanto ele roda (também quando a janela é fechada pelo X). |
| `graph_symbols` | texto | `"auto"` | `"auto"`, `"sixel"`, `"braille"`, `"block"` | Como os gráficos e as barras são desenhados. `auto` usa imagens Sixel onde o terminal aceita (o Windows Terminal embutido aceita) e braille nos demais; `braille` usa caracteres de texto e `block` usa blocos em oitavos, para terminais sem braille. Maximizado em 1920x1080, `braille` usa cerca de metade da RAM do Sixel e, na aba Geral, um terço da CPU, contando o terminal ([`benchmarks.md`](../benchmarks.md)). |
| `language` | texto | `"en-US"` | `"en-US"`, `"pt-BR"` | Idioma da interface (`pt-BR` usa vírgula decimal). Mensagens de erro do sistema e dos drivers ficam como o Windows as dá. |
| `check_updates` | booleano | `true` | `true`, `false` | Consulta as releases do GitHub uma vez na abertura e oferece a atualização, conferida por Ed25519, quando há versão nova. |
| `debug` | booleano | `false` | `true`, `false` | Grava todos os erros dos coletores (inclusive os transitórios ou tolerados) no `wintop-debug.log`. |
| `proc_user_col` | booleano | `true` | `true`, `false` | Mostra ou esconde a coluna `Usuário` na aba **Processos**. Alterna na hora pelo menu `F2`. |
| `proc_disk_col` | booleano | `true` | `true`, `false` | Mostra ou esconde a coluna de `Disco` real (separada da `E/S` lógica) na aba **Processos**. Alterna na hora pelo menu `F2`. |
| `proc_net_cols` | booleano | `true` | `true`, `false` | Mostra ou esconde as colunas `Rede in` e `Rede out` (bytes de rede recebidos e enviados por segundo por processo, na unidade de `net_unit`) na aba **Processos**. Elas vêm de uma sessão ETW que só roda enquanto as colunas estão na tela; esconda-as para evitar esse custo em transferências muito rápidas. Alterna na hora pelo menu `F2`. |
| `proc_conns_col` | booleano | `false` | `true`, `false` | Mostra ou esconde a coluna opcional `Conex.` (contagem de sockets TCP/UDP por processo via `GetExtendedTcpTable`/`GetExtendedUdpTable`, sem handles de processo) na aba **Processos**. As tabelas de sockets só são lidas enquanto a coluna está na tela; se uma não puder ser lida, a coluna mostra `falha` e a causa aparece no cabeçalho da tabela. Alterna na hora pelo menu `F2`. |
| `proc_path_col` | booleano | `true` | `true`, `false` | Mostra ou esconde a coluna `Caminho` (caminho do executável pela classe 148, como caminho DOS) no fim da tabela da aba **Processos**; ela ocupa a largura que sobra e é a primeira a sair em tela estreita. Alterna na hora pelo menu `F2`. |
| `graph_window` | texto | `"auto"` | `"auto"`, `"1m"`, `"5m"`, `"15m"` | Janela de tempo dos gráficos da aba **Geral** (`auto` = 1 amostra por subcoluna; janelas fixas usam max-pooling para preservar picos e um anel de 5 s em intervalos curtos). Alterna na hora com `w` ou no menu `F2`. |
| `cpu_temp_alert_c` | inteiro | `90` | `0` (desligado) ou `50` a `115` | Limiar de temperatura da CPU (°C) para alertas na aba **Eventos** (com histerese de 2 °C). Muda na hora no menu `F2`. |
| `gpu_temp_alert_c` | inteiro | `85` | `0` (desligado) ou `50` a `115` | Limiar de temperatura da GPU (°C) para alertas na aba **Eventos** (com histerese de 2 °C). Muda na hora no menu `F2`. |
| `fps_drop_alert_pct` | inteiro | `30` | `0` (desligado) ou `10` a `90` | Queda percentual abaixo da média móvel de FPS que gera alerta na aba **Eventos** (intervalo de 10 s). Muda na hora no menu `F2`. |
| `[rtss] ignored` | lista de textos | 14 padrões | Nomes `.exe` em minúsculas | Executáveis com o hook do RTSS que nunca contam como o jogo ativo (navegadores, overlays, apps Electron, `windowsterminal.exe`). |
| `[colors]` | tabela | vazia | Textos `"#rrggbb"` | Cores avulsas por cima do `theme` escolhido. |

### Exemplo completo de `config.toml`

```toml
interval_ms = 1000
theme = "default"
fold_pool = "auto"
show_game = true
frametime_alert_ms = 33.3
net_unit = "bits"
mouse = true
start_maximized = true
remember_window = true
graph_symbols = "auto"
language = "pt-BR"
check_updates = true
debug = false
proc_user_col = true
proc_disk_col = true
proc_net_cols = true
proc_conns_col = false
proc_path_col = true
graph_window = "auto"
cpu_temp_alert_c = 90
gpu_temp_alert_c = 85
fps_drop_alert_pct = 30

[rtss]
ignored = [
    "claude.exe",
    "spotify.exe",
    "spotifast.exe",
    "zapfast.exe",
    "discord.exe",
    "chrome.exe",
    "msedge.exe",
    "firefox.exe",
    "msedgewebview2.exe",
    "steamwebhelper.exe",
    "gameoverlayui64.exe",
    "openlogi-overlay.exe",
    "yourphoneappproxyhost.exe",
    "windowsterminal.exe",
]

[colors]
# border = "#4b5263"
# high = "#ff8a65"
```

## Temas e cores em `[colors]`

O `wintop` traz cinco temas:

- `default`: bordas neutras escuras e gradiente de carga índigo, violeta e coral (`#1E1B4B` → `#7E57C2` → `#FF8A65`).
- `nord`: paleta ártica Nord.
- `gruvbox`: paleta escura e quente Gruvbox.
- `dracula`: paleta Dracula de alto contraste.
- `mono`: tons de cinza; só as falhas de coletor ficam em vermelho, com trilha distinta nas barras vazias (`⣀`) e seleção invertida.

Com a variável de ambiente `NO_COLOR` definida, a interface fica monocromática automaticamente.

Qualquer cor pode ser trocada em `[colors]`, no formato `"#rrggbb"`:

| Categoria | Chaves |
| --- | --- |
| Moldura e estados | `border`, `title`, `text`, `label`, `accent`, `ok`, `warn`, `neutral`, `fail`, `selected`, `dim` |
| Gradiente de carga | `low`, `mid`, `high` |
| Rede | `net_send`, `net_recv` |
| Jogo / FPS | `fps`, `fps_over`, `fps_low`, `frametime`, `frametime_spike`, `game` |
| Engines de vídeo da GPU | `encode`, `decode` |
| Segmentos da RAM | `ram_in_use`, `ram_compressed`, `ram_modified`, `ram_standby` |
| Segmentos da VRAM | `vram_app`, `vram_compositor`, `vram_browser`, `vram_system`, `vram_kernel` |
| Alertas de disco | `disk_low` (espaço livre abaixo de 10%) |

> [!NOTE]
> O estado de falha de um coletor sempre fica distinto, para um sensor ausente não se misturar ao texto cinza dos estados esperados.

## Teclado e mouse

A interface em pt-BR usa as mesmas teclas; só os textos mudam.

### Controles gerais

| Tecla | Ação |
| --- | --- |
| `1` – `5` ou `Tab` / `Shift+Tab` | Troca de aba: **Geral**, **Processos**, **GPU**, **Sensores**, **Eventos** |
| `+` / `-` | Diminui ou aumenta o intervalo de atualização em passos de 100 ms (gravado no `config.toml`) |
| `p` ou `Espaço` | Pausa ou retoma a tela (a coleta continua em segundo plano) |
| `F2` | Abre ou fecha o menu de **Opções** (também clicável em `[F2 Opções]` na barra de abas): tema, idioma, símbolos dos gráficos, unidade de rede, mouse, iniciar maximizado, intervalo de atualização, janela dos gráficos, caixa de jogo, Storage Space, árvore de processos, colunas `Usuário`, `Disco`, de rede e `Conex.` de processos, limiares de frametime e eventos, checar atualizações, log de depuração e abrir pasta do config (gravado na hora no `config.toml`) |
| `r` | Zera o mínimo/máximo da sessão, o histórico de temperaturas e o histórico de FPS/frametime do jogo |
| `g` | Próxima GPU, quando há mais de uma (abas **Geral** e **GPU**) |
| `?` | Abre ou fecha a ajuda (rolável) |
| `q` ou `Ctrl+C` | Sai do programa (`Esc` fecha janelas, filtro ou zoom, mas não sai na raiz) |

### Controles por aba

| Aba | Tecla | Ação |
| --- | --- | --- |
| Geral | `z` | Amplia uma caixa para a aba inteira; `z` passa para a próxima, `Esc` volta |
| Geral | `f` | Esconde ou mostra a caixa do jogo (o espaço vai para CPU, GPU e discos; gravado no `config.toml`) |
| Geral | `w` | Alterna a janela de tempo dos gráficos da aba Geral (`auto`, `1 min`, `5 min`, `15 min`; gravado no `config.toml`) |
| Processos, GPU | `↑` / `↓`, `j` / `k`, `PgUp` / `PgDn`, `Home` / `End` | Move a seleção |
| Processos, GPU | `←` / `→` | Troca a coluna de ordenação |
| Processos, GPU | `i` | Inverte a ordem |
| Processos, GPU | `/` e digitar (`Esc` limpa) | Filtra por nome do processo ou PID (aceita colar) |
| Processos | `Enter` | Abre o painel ao vivo de **detalhes do processo** (caminho do executável, linha de comando sob demanda em `c` pulada em jogos ativos/apps com hook do RTSS, usuário, sessão, pai, hora de início, prioridade, threads, handles, tempos CPU/usuário/kernel, trocas de contexto, pico/memória virtual, falhas de página, disco real vs E/S lógica, conexões TCP/UDP do processo com `r` para atualizar e minigráficos de CPU/RAM) |
| Processos | `e` | Liga ou desliga a árvore de processos pais e filhos |
| Processos | `o` | Abre no Explorer a pasta do executável do processo selecionado, com o arquivo selecionado (o caminho vem do kernel pelo PID; o processo não é aberto) |
| Processos | `Del` | Encerra o processo selecionado, depois da confirmação |
| Processos | `a` | Afinidade de CPU do processo selecionado ou da árvore: grade de threads da CPU (setas ou `h` `j` `k` `l` movem, `Espaço` alterna, `a` marca todas, `c` limpa, `v` inverte, `e` marca as threads pares em CPUs com SMT, `Tab` troca entre o processo e a árvore, `Enter` aplica, `Esc` cancela) |
| Processos | `n` | Prioridade do processo selecionado ou da árvore (`↑` / `↓` escolhem, `Tab` troca entre o processo e a árvore, `Enter` aplica; `Realtime` pede confirmação com `y`) |
| GPU | `Enter` | Lê sob demanda os runtimes de GPU do processo selecionado (pulado em apps com o hook do RTSS) |
| Sensores | `↑` / `↓`, `PgUp` / `PgDn`, `Home` / `End` | Rola a tabela de sensores |
| Sensores | `z` | Alterna a visão: tabela com gráficos de temperatura, só gráficos, só tabela (`Esc` volta à primeira) |
| Eventos | `↑` / `↓`, `j` / `k`, `PgUp` / `PgDn`, `Home` / `End` | Rola o registro de eventos da sessão (mais recentes primeiro) |
| Eventos | `←` / `→` | Filtra eventos por categoria (**Todos**, **GPU**, **CPU**, **Jogo**, **Disco**) |
| Eventos | `c` | Limpa os eventos registrados |

### Mouse

Com `mouse = true`:

- Clique nas abas para trocar de aba, ou em `[F2 Opções]` para abrir e fechar o menu de opções (clique nas seções, nas linhas ou em `◀`/`▶` dentro do menu).
- Clique numa linha para selecioná-la, ou num cabeçalho para ordenar e inverter.
- A rodinha rola as listas e a aba **Sensores**.
- Segure `Shift` ao arrastar para copiar texto do terminal.

## Opções de linha de comando

```powershell
wintop                  # Abre a interface (a primeira execução de uma cópia não instalada pergunta: instalar ou portátil)
wintop --check          # Faz duas coletas (aquecimento e medição) e mostra o estado de cada métrica
wintop --check --json   # O relatório em JSON: uma entrada por métrica, com chave estável (memory.standby, disk.3.free)
wintop --install        # Copia para C:\Program Files\wintop, registra em Aplicativos instalados e cria o atalho sem UAC
wintop --uninstall      # Remove a tarefa agendada, o atalho, a entrada de Aplicativos e os arquivos instalados
wintop --version        # Mostra a versão (também -V)
wintop --help           # Mostra o uso da linha de comando (também -h)
```
