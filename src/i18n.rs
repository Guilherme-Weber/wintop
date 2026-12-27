//! Idioma da interface: inglês americano (padrão) ou português do Brasil (`language` no
//! `config.toml`).
//!
//! O texto em inglês é a chave: o código continua escrevendo a interface em inglês e a tradução
//! acontece na hora de desenhar, nos ajudantes de texto da TUI (`label`, `text`, causas das
//! métricas, títulos). Textos montados com `format!` são traduzidos por partes: separados em
//! " · " e, se ainda não houver tradução, pelo prefixo (`PREFIXES`). Números e nomes passam
//! intactos. Erros do sistema e dos drivers (ex.: "NVML: Unknown Error") ficam como vieram.
//!
//! O idioma é da thread (a TUI desenha numa só): os testes em paralelo não interferem entre si.

use std::borrow::Cow;
use std::cell::Cell;
use std::collections::HashMap;
use std::sync::OnceLock;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Lang {
    #[default]
    EnUs,
    PtBr,
}

impl Lang {
    pub fn code(self) -> &'static str {
        match self {
            Self::EnUs => "en-US",
            Self::PtBr => "pt-BR",
        }
    }

    pub fn from_code(s: &str) -> Option<Self> {
        match s {
            "en-US" => Some(Self::EnUs),
            "pt-BR" => Some(Self::PtBr),
            _ => None,
        }
    }
}

thread_local! {
    static LANG: Cell<Lang> = const { Cell::new(Lang::EnUs) };
}

pub fn set(l: Lang) {
    LANG.with(|c| c.set(l));
}

pub fn get() -> Lang {
    LANG.with(Cell::get)
}

/// Separador decimal do idioma ("1.5" ou "1,5").
pub fn decimal(mut s: String) -> String {
    if get() == Lang::PtBr {
        // One ASCII byte for another: in place, no reallocation.
        while let Some(i) = s.find('.') {
            s.replace_range(i..=i, ",");
        }
    }
    s
}

/// `decimal` over formatted ASCII bytes (a stack buffer), in place.
pub fn decimal_bytes(s: &mut [u8]) {
    if get() == Lang::PtBr {
        for b in s.iter_mut().filter(|b| **b == b'.') {
            *b = b',';
        }
    }
}

/// `tr` for a static text: borrowed in en-US and on an exact table hit (no allocation).
pub fn tr_static(s: &'static str) -> Cow<'static, str> {
    tr(s)
}

/// Tradução de um texto da interface (o próprio texto em inglês, sem tradução).
pub fn tr(s: &str) -> Cow<'_, str> {
    if get() == Lang::EnUs {
        return Cow::Borrowed(s);
    }
    let core = s.trim();
    if core.is_empty() {
        return Cow::Borrowed(s);
    }
    let start = s.len() - s.trim_start().len();
    let (lead, trail) = (&s[..start], &s[start + core.len()..]);
    if let Some(&t) = table().get(core) {
        if lead.is_empty() && trail.is_empty() {
            return Cow::Borrowed(t);
        }
        let mut out = String::with_capacity(lead.len() + t.len() + trail.len());
        out.push_str(lead);
        out.push_str(t);
        out.push_str(trail);
        return Cow::Owned(out);
    }
    if let Some(t) = tr_core(core) {
        return Cow::Owned(format!("{lead}{t}{trail}"));
    }
    #[cfg(test)]
    misses::note(core);
    Cow::Borrowed(s)
}

/// Textos que passaram pelo `tr` em pt-BR sem tradução (só nos testes): o teste da interface
/// desenha as telas em pt-BR e exige que nada escape, fora o que é igual nos dois idiomas.
#[cfg(test)]
pub mod misses {
    use std::cell::RefCell;
    use std::collections::BTreeSet;

    thread_local! {
        static SEEN: RefCell<Option<BTreeSet<String>>> = const { RefCell::new(None) };
    }

    pub(super) fn note(core: &str) {
        SEEN.with_borrow_mut(|s| {
            if let Some(s) = s {
                s.insert(core.to_string());
            }
        });
    }

    /// Executa `f` registrando os textos sem tradução desta thread.
    pub fn record(f: impl FnOnce()) -> BTreeSet<String> {
        SEEN.set(Some(BTreeSet::new()));
        f();
        SEEN.take().unwrap_or_default()
    }
}

fn tr_core(core: &str) -> Option<String> {
    let table = table();
    if let Some(t) = table.get(core) {
        return Some((*t).to_string());
    }
    // Partes separadas por " · " (títulos e linhas montadas). Uma chave que também tem " · "
    // ("session min · max (r resets)") vale inteira: a sequência mais longa da tabela primeiro.
    if core.contains(" · ") {
        let parts: Vec<&str> = core.split(" · ").collect();
        let mut out: Vec<String> = Vec::with_capacity(parts.len());
        let mut scratch = String::with_capacity(core.len());
        let mut i = 0;
        while i < parts.len() {
            let whole = (i + 2..=parts.len()).rev().find_map(|j| {
                scratch.clear();
                for (k, p) in parts[i..j].iter().enumerate() {
                    if k > 0 {
                        scratch.push_str(" · ");
                    }
                    scratch.push_str(p);
                }
                table.get(scratch.as_str()).map(|t| (j, t))
            });
            if let Some((j, t)) = whole {
                out.push((*t).to_string());
                i = j;
            } else {
                let p = parts[i];
                out.push(tr_core(p.trim()).unwrap_or_else(|| p.to_string()));
                i += 1;
            }
        }
        let joined = out.join(" · ");
        return (joined != core).then_some(joined);
    }
    if let Some(rest) = core
        .strip_prefix("gpu ")
        .and_then(|s| s.strip_suffix(" processes"))
        && rest.contains('/')
    {
        return Some(format!("processos da gpu {rest}"));
    }
    for (en, pt) in PREFIXES {
        // O rótulo pode ser só o prefixo ("limited by "), já sem o espaço do fim.
        if core == en.trim_end() {
            return Some(pt.trim_end().to_string());
        }
        if let Some(rest) = core.strip_prefix(en) {
            let rest = tr_core(rest).unwrap_or_else(|| rest.to_string());
            return Some(format!("{pt}{rest}"));
        }
    }
    for (en, pt) in SUFFIXES {
        if let Some(head) = core.strip_suffix(en) {
            let head = tr_core(head).unwrap_or_else(|| head.to_string());
            return Some(format!("{head}{pt}"));
        }
    }
    None
}

fn table() -> &'static HashMap<&'static str, &'static str> {
    static T: OnceLock<HashMap<&'static str, &'static str>> = OnceLock::new();
    T.get_or_init(|| PT_BR.iter().copied().collect())
}

/// Começos de textos montados (o resto é traduzido de novo, se der).
const PREFIXES: &[(&str, &str)] = &[
    ("skipped: ", "pulado: "),
    (
        "config not saved, syntax error in the file: ",
        "config não gravado, erro de sintaxe no arquivo: ",
    ),
    ("Fan ", "Vent. "),
    ("this tab needs ", "esta aba precisa de "),
    ("; the terminal is ", "; o terminal tem "),
    ("min ", "mín "),
    ("hottest ", "mais quente "),
    ("Package ", "Pacote "),
    ("Core ", "Núcleo "),
    ("RAPL not available: ", "RAPL indisponível: "),
    ("CPU not supported (", "CPU sem suporte ("),
    ("max ", "máx "),
    ("gpu processes", "processos da gpu"),
    ("zoom: ", "zoom: "),
    ("history ", "histórico "),
    ("collection ", "coleta "),
    ("from row ", "a partir da linha "),
    ("graphs synced to the ", "gráficos no ritmo de "),
    ("limited by ", "limitado pela "),
    ("ended ", "encerrado "),
    ("affinity updated: ", "afinidade atualizada: "),
    ("priority updated: ", "prioridade atualizada: "),
    ("location opened: ", "local aberto: "),
    ("no process updated (", "nenhum processo atualizado ("),
    ("update failed: ", "falha na atualização: "),
    ("scale ", "escala "),
    ("speed avg ", "clock médio "),
    ("session RAM ", "sessão RAM "),
    ("session VRAM ", "sessão VRAM "),
    ("disconnected: ", "desconectadas: "),
    ("peak ", "pico "),
    ("(max ", "(máx "),
    ("Disk ", "Disco "),
    ("S=sys P=page", "S=sis P=pag"),
];

/// Finais de textos montados ("12 processes").
const SUFFIXES: &[(&str, &str)] = &[
    (" processes", " processos"),
    (" members)", " membros)"),
    (" sources failing", " fontes com falha"),
    (" used", " em uso"),
    (" free", " livre"),
    (" reserved", " reservada"),
    (" commit", " confirmada"),
    (" more (z)", " a mais (z)"),
    (" more (taller terminal)", " a mais (terminal mais alto)"),
    (" more", " a mais"),
    (" ms tick", " ms"),
    (" logical", " lógicos"),
    (" cores", " núcleos"),
    (" speed", " velocidade"),
    ("[d] fold pool", "[d] recolher pool"),
    ("[d] expand pool", "[d] expandir pool"),
    (
        " has no executable file on a drive",
        " não tem executável em uma unidade",
    ),
    (" has no executable file", " não tem arquivo executável"),
    (" already exited", " já foi encerrado"),
    (": unexpected path", ": caminho inesperado"),
    (
        ": the executable file no longer exists",
        ": o arquivo executável não existe mais",
    ),
];

/// Português do Brasil. Rótulos curtos alinhados em colunas (3D, encode, VRAM, temp, util,
/// gfx, clk, PCIe...) ficam como estão: são termos técnicos e mudar a largura desalinharia as
/// colunas.
const PT_BR: &[(&str, &str)] = &[
    ("other", "outro"),
    ("other engine", "outro mecanismo"),
    // Abas e caixas.
    ("Overview", "Geral"),
    ("Processes", "Processos"),
    ("Sensors", "Sensores"),
    ("cpu + memory", "cpu + memória"),
    ("disks", "discos"),
    ("game", "jogo"),
    ("memory", "memória"),
    ("processes", "processos"),
    ("sensors", "sensores"),
    ("temperatures", "temperaturas"),
    ("session", "sessão"),
    ("end process", "encerrar processo"),
    // Atualização.
    ("update", "atualização"),
    ("is available (this is", "está disponível (esta é a"),
    ("). Update now?", "). Atualizar agora?"),
    ("update and restart", "atualizar e reiniciar"),
    ("not now", "agora não"),
    ("Downloading", "Baixando"),
    (
        "Checking the signature, then wintop restarts.",
        "Conferindo a assinatura; depois o wintop reinicia.",
    ),
    ("help", "ajuda"),
    ("net", "rede"),
    ("min", "mín"),
    ("max", "máx"),
    ("· max", "· máx"),
    ("↑ send  ↓ receive", "↑ envio  ↓ recebimento"),
    // Rodapé.
    ("tabs", "abas"),
    ("reset min/max", "zerar mín/máx"),
    ("theme", "tema"),
    ("fold pool", "recolher pool"),
    ("expand pool", "expandir pool"),
    ("hide fps", "ocultar fps"),
    ("show fps", "mostrar fps"),
    ("next gpu", "próxima gpu"),
    ("pause", "pausar"),
    ("resume", "retomar"),
    ("quit", "sair"),
    ("select", "selecionar"),
    ("sort", "ordenar"),
    ("invert", "inverter"),
    ("filter", "filtrar"),
    ("clear filter", "limpar filtro"),
    ("tree", "árvore"),
    ("detail", "detalhe"),
    ("location", "local"),
    ("affinity", "afinidade"),
    ("priority", "prioridade"),
    ("scroll", "rolar"),
    ("type", "digite"),
    ("to filter", "para filtrar"),
    ("keep", "manter"),
    ("clear", "limpar"),
    ("cancel", "cancelar"),
    ("End", "Encerrar"),
    (
        "? Unsaved work in it is lost.",
        "? O trabalho não salvo nele será perdido.",
    ),
    ("of", "de"),
    ("filter:", "filtro:"),
    ("all OK", "tudo OK"),
    ("sources: all OK", "fontes: tudo OK"),
    ("! failed", "! falhou"),
    ("! 1 source failing", "! 1 fonte com falha"),
    ("[PAUSED · p resumes]", "[PAUSADO · p retoma]"),
    ("[PAUSED]", "[PAUSADO]"),
    ("(z next, esc back)", "(z próxima, esc volta)"),
    ("any key closes", "qualquer tecla fecha"),
    (
        "↑↓ scroll · any key closes",
        "↑↓ rolar · qualquer tecla fecha",
    ),
    // Ajuda.
    ("p, space", "p, espaço"),
    (
        "click tabs/rows/headers; Shift+drag to select text",
        "clique em abas/linhas/colunas; Shift+arrastar seleciona texto",
    ),
    (
        "switch tabs (Overview, Processes, GPU, Sensors, Events)",
        "trocar de aba (Geral, Processos, GPU, Sensores, Eventos)",
    ),
    (
        "update interval (100 ms steps, saved to config.toml)",
        "intervalo de atualização (passos de 100 ms, salvo no config.toml)",
    ),
    (
        "pause the screen (collection keeps running)",
        "pausar a tela (a coleta continua)",
    ),
    (
        "Overview/Sensors: zoom box or temperature graphs (esc back)",
        "Geral/Sensores: ampliar caixa ou gráficos de temp. (esc volta)",
    ),
    (
        "Overview: hide or show the game box (FPS and frametime)",
        "Geral: ocultar ou mostrar a caixa de jogo (FPS e frametime)",
    ),
    (
        "reset session min/max and the game history",
        "zerar mín/máx da sessão e o histórico do jogo",
    ),
    (
        "next GPU, with more than one (Overview, GPU)",
        "próxima GPU, quando houver mais de uma (Geral, GPU)",
    ),
    (
        "open the options menu (theme, language, units, alerts...)",
        "abrir o menu de opções (tema, idioma, unidades, alertas...)",
    ),
    // Options menu.
    ("Options", "Opções"),
    ("Alerts and events", "Alertas e eventos"),
    ("Updates and debug", "Atualizações e depuração"),
    ("Theme", "Tema"),
    ("Language", "Idioma"),
    ("Graph symbols", "Símbolos dos gráficos"),
    ("Usage % color", "Cor nos % de uso"),
    ("graph gradient", "gradiente do gráfico"),
    ("Network unit", "Unidade de rede"),
    ("Start maximized", "Iniciar maximizado"),
    ("Refresh interval", "Intervalo de atualização"),
    ("Game box", "Caixa de jogo"),
    ("Frametime alert", "Alerta de frametime"),
    ("Check for updates", "Checar atualizações"),
    ("Debug log", "Log de depuração"),
    ("Open config folder", "Abrir pasta do config"),
    ("auto", "automático"),
    ("block", "blocos"),
    ("fold", "recolher"),
    ("expand", "expandir"),
    ("wintop window", "janela do wintop"),
    ("+ / - keys", "teclas + / -"),
    ("f on Overview", "f na aba Geral"),
    ("e on Processes", "e na aba Processos"),
    ("on startup", "ao abrir"),
    (
        "Custom colors ([colors]): edit config.toml",
        "Cores avulsas ([colors]): editar config.toml",
    ),
    (
        "Ignored apps ([rtss] ignored): edit config.toml",
        "Apps ignorados ([rtss] ignored): editar config.toml",
    ),
    ("User column", "Coluna Usuário"),
    ("Disk column", "Coluna Disco"),
    ("Connections column", "Coluna Conexões"),
    ("Path column", "Coluna Caminho"),
    ("executable location", "local do executável"),
    ("TCP/UDP sockets", "sockets TCP/UDP"),
    ("Conns", "Conex."),
    ("Net in", "Rede in"),
    ("Net out", "Rede out"),
    ("network:", "rede:"),
    ("Network columns", "Colunas de rede"),
    ("received and sent", "recebido e enviado"),
    ("connections:", "conexões:"),
    ("fail", "falha"),
    ("Network", "Rede"),
    ("established", "estab."),
    ("listen", "escutando"),
    ("refresh", "atualizar"),
    ("reading...", "lendo..."),
    (
        "socket table reader panicked",
        "o leitor de conexões falhou",
    ),
    ("real disk, not cache", "disco real, sem cache"),
    // Process & GPU detail drawers.
    ("Process", "Processo"),
    ("GPU Process", "Processo GPU"),
    ("read runtimes", "ler runtimes"),
    ("exited", "encerrado"),
    ("esc close", "esc fechar"),
    ("close detail", "fechar detalhe"),
    ("Path", "Caminho"),
    ("open", "abrir"),
    ("Command", "Comando"),
    ("command", "comando"),
    ("read command line", "ler linha de comando"),
    ("(on demand)", "(sob demanda)"),
    ("User", "Usuário"),
    ("Session", "Sessão"),
    ("Parent", "Pai"),
    ("Started", "Iniciado"),
    ("Priority", "Prioridade"),
    ("Package", "Pacote"),
    ("Disk", "Disco"),
    ("user", "usuário"),
    ("ctx switches", "trocas ctx"),
    ("private", "privada"),
    ("peak WS", "pico WS"),
    ("hard faults", "faltas disco"),
    ("read", "leitura"),
    ("write", "escrita"),
    ("I/O total", "E/S total"),
    ("open location", "abrir local"),
    ("read command", "ler comando"),
    ("copy", "copiar"),
    (
        "copied path to clipboard",
        "caminho copiado para a área de transferência",
    ),
    (
        "copied command line to clipboard",
        "linha de comando copiada para a área de transferência",
    ),
    (
        "copied name to clipboard",
        "nome copiado para a área de transferência",
    ),
    (
        "copied event to clipboard",
        "evento copiado para a área de transferência",
    ),
    (
        "clipboard unavailable",
        "área de transferência indisponível",
    ),
    ("command line reader panicked", "o leitor de comando falhou"),
    (
        "Processes / GPU: docked detail panel",
        "Processos / GPU: painel inferior de detalhe",
    ),
    ("Graph window", "Janela dos gráficos"),
    ("w on Overview", "w na Geral"),
    (
        "Overview: cycle graph time window (auto, 1, 5, 15 min)",
        "Geral: alternar janela dos gráficos (auto, 1, 5, 15 min)",
    ),
    ("margin", "margem"),
    ("Thermal margin", "Margem térmica"),
    ("Events", "Eventos"),
    ("events", "eventos"),
    ("All", "Todos"),
    ("Game", "Jogo"),
    ("off", "desligado"),
    ("category", "categoria"),
    ("CPU temp alert", "Alerta temp. CPU"),
    ("GPU temp alert", "Alerta temp. GPU"),
    ("FPS drop alert", "Alerta queda de FPS"),
    ("Events tab", "aba Eventos"),
    ("below average", "abaixo da média"),
    ("FPS drop", "queda FPS"),
    ("FPS drop to", "queda de FPS para"),
    ("avg", "média"),
    ("throttling", "com throttle"),
    ("for", "por"),
    ("limit", "limite"),
    ("started", "iniciado"),
    ("SMART predicts failure", "SMART prevê falha"),
    ("free space below 10%", "espaço livre abaixo de 10%"),
    (
        "No events recorded yet. GPU throttling, temperature alerts, game sessions, FPS drops, SMART warnings, and low disk space appear here.",
        "Nenhum evento registrado ainda. Limitação de GPU, alertas de temperatura, sessões de jogo, quedas de FPS, avisos de SMART e pouco espaço em disco aparecem aqui.",
    ),
    (
        "No events match this category filter.",
        "Nenhum evento corresponde a este filtro de categoria.",
    ),
    ("pane", "painel"),
    ("change", "alterar"),
    ("close", "fechar"),
    ("saved to config.toml", "salvo em config.toml"),
    ("config folder opened", "pasta do config aberta"),
    ("config folder not found", "pasta do config não encontrada"),
    (
        "config folder: unexpected path",
        "pasta do config: caminho inesperado",
    ),
    (
        "select a row (PgUp/PgDn, Home/End)",
        "selecionar uma linha (PgUp/PgDn, Home/End)",
    ),
    (
        "sort column / invert order (Processes, GPU)",
        "coluna da ordem / inverter (Processos, GPU)",
    ),
    (
        "filter by name or PID / clear the filter",
        "filtrar por nome ou PID / limpar o filtro",
    ),
    (
        "GPU tab: GPU runtimes of the selected process (on demand)",
        "aba GPU: runtimes de GPU do processo selecionado (sob demanda)",
    ),
    (
        "Processes tab: process tree / end selected process (confirms)",
        "aba Processos: árvore / encerrar processo (pede confirmação)",
    ),
    (
        "Processes tab: CPU affinity / priority / file location",
        "aba Processos: afinidade de CPU / prioridade / local do arquivo",
    ),
    ("quit (Ctrl+C also works)", "sair (Ctrl+C também funciona)"),
    ("red text", "texto vermelho"),
    (
        "a failed source, with its cause; gray = expected state",
        "uma fonte com falha, com a causa; cinza = estado esperado",
    ),
    (
        "kernel (privileged) share of the CPU time, darker in the graphs",
        "parte do kernel (privilegiada) no tempo de CPU, mais escura nos gráficos",
    ),
    (
        "disk active time / average response time",
        "tempo ativo do disco / tempo médio de resposta",
    ),
    (
        "disk with the system / with a page file",
        "disco com o sistema / com arquivo de paginação",
    ),
    (
        "per frame: ETW or RTSS pipe (exact); approx = shared-memory sampling",
        "por frame: ETW ou pipe do RTSS (exatos); aprox. = memória compartilhada",
    ),
    (
        "frames rendered by the game; the rest are generated (frame gen), darker",
        "frames renderizados pelo jogo; o resto é gerado (frame gen), mais escuro",
    ),
    (
        "frametime; average FPS of the slowest 1% and 0.1% frames",
        "frametime; FPS médio dos 1% e 0,1% frames mais lentos",
    ),
    (
        "AMD control/per-chiplet temps (Intel: Package, Core)",
        "temp. de controle/por chiplet da AMD (Intel: Pacote, Núcleo)",
    ),
    // Estados e avisos.
    (
        "waiting for the first collection",
        "aguardando a primeira coleta",
    ),
    (
        "memory: waiting for the first collection",
        "memória: aguardando a primeira coleta",
    ),
    (
        "waiting for the first reading",
        "aguardando a primeira leitura",
    ),
    ("VRAM: waiting", "VRAM: aguardando"),
    ("wait", "aguarde"),
    ("terminal too small", "terminal pequeno demais"),
    (
        "resize the window, or press q to quit",
        "aumente a janela ou tecle q para sair",
    ),
    (
        "no process matches the filter",
        "nenhum processo corresponde ao filtro",
    ),
    (
        "press enter for process details (r reads modules; never on RTSS-hooked apps)",
        "tecle enter para detalhes do processo (r lê módulos; nunca em apps com o hook do RTSS)",
    ),
    ("reading modules...", "lendo os módulos..."),
    ("active", "ativo"),
    (
        "none of the known GPU runtimes",
        "nenhum dos runtimes de GPU conhecidos",
    ),
    (
        "graphs scroll while idle · r resets",
        "gráficos andam no ocioso · r zera",
    ),
    ("lows over 60 s", "lows dos últimos 60 s"),
    ("session min · max (r resets)", "sessão mín · máx (r zera)"),
    ("pipe: exact", "pipe: exato"),
    ("ETW: exact", "ETW: exato"),
    (
        "approx. (game opened before wintop)",
        "aprox. (jogo aberto antes do wintop)",
    ),
    (
        "approx. (frametime pipe failed)",
        "aprox. (pipe de frametime falhou)",
    ),
    ("FAILURE PREDICTED", "FALHA PREVISTA"),
    (
        "the drive predicts a failure, back up its data",
        "o disco prevê uma falha: faça backup dos dados",
    ),
    ("enabled", "ativada"),
    ("disabled", "desativada"),
    ("none", "nenhum"),
    ("idle", "ocioso"),
    ("game · idle", "jogo · ocioso"),
    ("game · RTSS unavailable", "jogo · RTSS indisponível"),
    // Rótulos.
    ("in use", "em uso"),
    ("compressed", "comprimida"),
    ("raw", "real"),
    ("boot peak", "pico boot"),
    ("paging", "paginação"),
    ("hw res", "res. hw"),
    ("hardware reserved", "reservada p/ hardware"),
    ("bad pages", "páginas defeituosas"),
    ("bad RAM pages", "páginas de RAM defeituosas"),
    ("hardware fault", "falha de hardware"),
    ("modified", "modificada"),
    ("free", "livre"),
    ("free space", "espaço livre"),
    ("used", "em uso"),
    ("reserved", "reservada"),
    ("kernel pools", "pools do kernel"),
    ("paged", "paginado"),
    ("non-paged", "não paginado"),
    ("by kind", "por tipo"),
    ("adapter  3D/compute", "adaptador  3D/compute"),
    ("adapter  busiest engine", "adaptador  engine mais usada"),
    ("memory activity", "atividade da memória"),
    ("per core", "por núcleo"),
    ("kernel per core", "kernel por núcleo"),
    ("resolution", "resolução"),
    ("Name", "Nome"),
    ("Value", "Valor"),
    ("Min", "Mín"),
    ("Max", "Máx"),
    ("Temperature", "Temperatura"),
    ("Slowdown limit", "Limite de redução"),
    ("Power", "Potência"),
    ("Power (APU pkg)", "Potência (pacote APU)"),
    ("(APU pkg)", "(pacote APU)"),
    ("Power limit", "Limite de potência"),
    ("Package power", "Potência do pacote"),
    ("Graphics clock", "Clock gráfico"),
    ("SM clock", "Clock SM"),
    ("Memory clock", "Clock da memória"),
    ("Video clock", "Clock de vídeo"),
    ("Throttle", "Limitação"),
    ("PCIe link", "Link PCIe"),
    ("Disks", "Discos"),
    ("Battery", "Bateria"),
    ("Status", "Estado"),
    ("Charge", "Carga"),
    ("AC (charging)", "AC (carregando)"),
    ("Discharging", "Descarregando"),
    ("SMART health", "Saúde SMART"),
    ("NVML sensors", "Sensores do NVML"),
    ("Memory", "Memória"),
    ("Shared", "Compart."),
    ("Paged", "Paginada"),
    ("Read", "Leitura"),
    ("Write", "Escrita"),
    ("drive / model", "unidade / modelo"),
    ("drive", "unidade"),
    ("temperature", "temperatura"),
    ("bus", "barramento"),
    ("media type", "tipo de mídia"),
    ("capacity", "capacidade"),
    ("I/O counters", "contadores de E/S"),
    ("(below)", "(abaixo)"),
    ("model", "modelo"),
    // Causas (neutras e falhas) escritas pelo wintop.
    ("no 3D game in focus", "nenhum jogo 3D em foco"),
    (
        "no frames in the last second",
        "nenhum frame no último segundo",
    ),
    ("asleep", "repouso"),
    ("stopped", "parado"),
    ("disconnected", "desconectada"),
    ("no volume", "sem volume"),
    ("protected", "protegido"),
    ("not read", "não lido"),
    ("not read yet", "ainda não lido"),
    (
        "waiting for a second sample",
        "aguardando a segunda amostra",
    ),
    ("waiting for samples", "aguardando amostras"),
    (
        "disk changed: waiting for a new reading",
        "disco trocado: aguardando nova leitura",
    ),
    ("disk removed", "disco removido"),
    ("disk not found", "disco não encontrado"),
    ("see the member disks", "ver os discos membros"),
    ("no member temperature", "sem temperatura dos membros"),
    ("not reported by the drive", "não informado pelo disco"),
    ("not reported by the driver", "não informado pelo driver"),
    ("not reported by firmware", "não informado pelo firmware"),
    ("not supported by Windows", "sem suporte no Windows"),
    ("needs elevation", "requer elevação"),
    ("no page file", "sem arquivo de paginação"),
    ("not supported by NVML", "sem suporte no NVML"),
    ("needs NVML (NVIDIA only)", "requer NVML (só NVIDIA)"),
    (
        "not reported by AMD driver",
        "não informado pelo driver AMD",
    ),
    ("not applicable (AMD)", "não aplicável (AMD)"),
    (
        "integrated GPU (no dedicated fan)",
        "GPU integrada (sem vent. dedicada)",
    ),
    ("current limit", "limite de corrente"),
    ("power cap", "limite de potência"),
    ("HW thermal", "térmico (HW)"),
    (
        "no video encode engine reported",
        "sem engine de codificação de vídeo",
    ),
    (
        "no video decode engine reported",
        "sem engine de decodificação de vídeo",
    ),
    ("no other engine reported", "nenhuma outra engine informada"),
    (
        "driver version not reported by DXGI",
        "versão do driver não informada pelo DXGI",
    ),
    (
        "several identical GPUs: NVML-DXGI matching pending",
        "várias GPUs iguais: associação NVML-DXGI pendente",
    ),
    (
        "NVIDIA GPU not listed by NVML",
        "GPU NVIDIA fora da lista do NVML",
    ),
    (
        "NVML GPU not found in DXGI",
        "GPU do NVML não encontrada no DXGI",
    ),
    (
        "adapter has no PDH instance",
        "adaptador sem instância no PDH",
    ),
    ("no GPU found", "nenhuma GPU encontrada"),
    (
        "no GPU found (NVML and DXGI)",
        "nenhuma GPU encontrada (NVML e DXGI)",
    ),
    ("CPU not supported (not AMD)", "CPU sem suporte (não é AMD)"),
    (
        "CPU has no digital thermal sensor",
        "CPU sem sensor térmico digital",
    ),
    ("no valid core sensor", "nenhum sensor de núcleo válido"),
    (
        "no valid temperature sensor",
        "nenhum sensor de temperatura válido",
    ),
    ("n/a", "n/d"),
    ("empty", "vazio"),
    (
        "not validated on this CPU family",
        "não validado nesta família de CPU",
    ),
    (
        "monolithic APU (no CCD sensors)",
        "APU monolítica (sem sensores de CCD)",
    ),
    ("no valid CCD sensor", "nenhum sensor de CCD válido"),
    ("RTSS not running", "RTSS fechado"),
    (
        "the ETW session was stopped",
        "a sessão do ETW foi encerrada",
    ),
    (
        "RTSS not running (started, but no shared memory yet)",
        "RTSS fechado (iniciado, ainda sem memória compartilhada)",
    ),
    ("starting RTSS", "iniciando o RTSS"),
    ("not started in --check", "não iniciado no --check"),
    (
        "resolution not reported by RTSS",
        "resolução não informada pelo RTSS",
    ),
    ("not available in this game", "indisponível neste jogo"),
    ("no frametime", "sem frametime"),
    ("link speed unknown", "velocidade do link desconhecida"),
    ("interface disappeared", "a interface sumiu"),
    (
        "counter went backwards (interface reset)",
        "contador voltou (interface reiniciada)",
    ),
    (
        "counters went backwards (disk reset)",
        "contadores voltaram (disco reiniciado)",
    ),
    (
        "no physical network interface",
        "nenhuma interface de rede física",
    ),
    (
        "no physical disk could be opened",
        "nenhum disco físico pôde ser aberto",
    ),
    (
        "no read access (not elevated?)",
        "sem acesso de leitura (não elevado?)",
    ),
    (
        "no read/write access (not elevated?)",
        "sem acesso de leitura/escrita (não elevado?)",
    ),
    ("pool without a virtual disk", "pool sem disco virtual"),
    (
        "a virtual disk does not report its pool",
        "um disco virtual não informa o pool dele",
    ),
    (
        "no Storage Spaces header",
        "sem cabeçalho do Storage Spaces",
    ),
    (
        "process changed: select it again",
        "o processo mudou: selecione de novo",
    ),
    ("module reader panicked", "o leitor de módulos falhou"),
    ("location opener panicked", "a abertura do local falhou"),
    (
        "Windows folder not found",
        "pasta do Windows não encontrada",
    ),
    (
        "skipped: 3D app hooked by RTSS (anticheat safety)",
        "pulado: app 3D com o hook do RTSS (segurança do anticheat)",
    ),
    (
        "skipped: started less than 5 s ago (anticheat safety)",
        "pulado: iniciado há menos de 5 s (segurança do anticheat)",
    ),
    (
        "skipped: waiting for RTSS to list the hooked apps (anticheat safety)",
        "pulado: aguardando o RTSS listar os apps com hook (segurança do anticheat)",
    ),
    (
        "needs RTSS shared memory 2.20+",
        "requer memória compartilhada do RTSS 2.20+",
    ),
    (
        "needs RTSS shared memory 2.21+",
        "requer memória compartilhada do RTSS 2.21+",
    ),
    ("stopping", "parando"),
    // Rótulos curtos da aba Geral (2026-12-09). Os de coluna (RAM, commit, pagefile; VRAM,
    // shared, phys) cabem na largura do inglês sempre que há abreviação natural; senão a coluna
    // cresce (`col_w`). A linha de paginação só tem 16 colunas para "in 0/s  out 0/s".
    ("power", "potência"),
    ("fans", "vent."),
    ("Fans", "Ventoinhas"),
    ("throttle", "limitação"),
    ("slowdown", "redução"),
    ("gfx", "gráf"),
    ("video", "vídeo"),
    ("mem act", "memória"),
    ("shared", "compart."),
    ("fixed", "fixa"),
    ("from RAM", "da RAM"),
    ("signal", "sinal"),
    ("Open", "Aberta"),
    ("Secured", "Protegida"),
    ("phys", "física"),
    ("system", "sistema"),
    ("browser", "navegador"),
    ("standby", "em espera"),
    ("commit", "confirm."),
    ("Commit", "Confirm."),
    ("pagefile", "arq. pag"),
    ("in", "ent"),
    ("out", "saí"),
    ("engines", "mecanismos"),
    ("GPU busy", "GPU ocupada"),
    ("CPU busy", "CPU ocupada"),
    ("/ wait", "/ espera"),
    ("render lat", "lat. render"),
    ("approx.", "aprox."),
    ("act, resp", "atv, resp"),
    (
        "(clocks, temp, power, fans, PCIe, P-state)",
        "(clocks, temp, potência, vent., PCIe, P-state)",
    ),
    // Cabeçalhos da tabela de discos (mesmo comprimento: as colunas não andam).
    (
        "bus    typ     cap    free flg",
        "barr.  tipo    cap   livre flg",
    ),
    ("cap    free flg", "cap   livre flg"),
    (
        "act      read     write      temp",
        "atv   leitura   escrita      temp",
    ),
    (
        "act      read     write     temp",
        "atv   leitura   escrita     temp",
    ),
    (
        "act    resp      read     write   iops   q      temp",
        "atv    resp   leitura   escrita   iops   q      temp",
    ),
    (
        "act    resp      read     write      temp",
        "atv    resp   leitura   escrita      temp",
    ),
    // Balões de afinidade de CPU e prioridade (aba Processos).
    ("CPU affinity", "afinidade de CPU"),
    ("process priority", "prioridade do processo"),
    ("Target:", "Alvo:"),
    ("This process", "Só este processo"),
    ("Process tree", "Árvore de processos"),
    ("(no child processes)", "(sem processos filhos)"),
    ("move", "mover"),
    ("space", "espaço"),
    ("toggle", "marcar"),
    ("all", "todas"),
    ("even", "pares"),
    ("scope", "alvo"),
    ("apply", "aplicar"),
    (
        "select at least one CPU thread",
        "selecione ao menos uma thread da CPU",
    ),
    ("Realtime", "Tempo real"),
    ("High", "Alta"),
    ("Above normal", "Acima do normal"),
    ("Below normal", "Abaixo do normal"),
    ("Low", "Baixa"),
    (
        "highest; may freeze the system",
        "máxima; pode travar o sistema",
    ),
    ("above standard apps", "acima dos apps comuns"),
    ("higher than standard", "maior que o padrão"),
    ("default priority", "prioridade padrão"),
    ("lower than standard", "menor que o padrão"),
    ("runs only when idle", "roda só quando ocioso"),
    ("current", "atual"),
    (
        "Realtime can freeze the system if CPU hits 100%. Confirm?",
        "Tempo real pode travar o sistema se a CPU chegar a 100%. Confirmar?",
    ),
    ("apply realtime", "aplicar tempo real"),
    // Gráficos de temperaturas na aba Sensores.
    ("graphs", "gráficos"),
    ("table", "tabela"),
    ("split", "dividir"),
    ("z zoom", "z ampliar"),
    ("z table", "z tabela"),
    ("esc back", "esc volta"),
    ("more", "a mais"),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ingles_e_a_chave() {
        set(Lang::EnUs);
        assert_eq!(tr(" fold pool  "), " fold pool  ");
        assert_eq!(decimal("1.5".into()), "1.5");
    }

    #[test]
    fn texto_inteiro_traduz_sem_alocar() {
        // A tabela nasce na primeira tradução (uma vez por processo).
        set(Lang::PtBr);
        let _ = tr("free space");
        let (a, n_en) = crate::alloc_count::allocations(|| {
            set(Lang::EnUs);
            tr("free space").len()
        });
        let (b, n_pt) = crate::alloc_count::allocations(|| {
            set(Lang::PtBr);
            tr("free space").len()
        });
        set(Lang::EnUs);
        assert_eq!((a, b), ("free space".len(), "espaço livre".len()));
        assert_eq!(
            (n_en, n_pt),
            (0, 0),
            "tr alocou (en-US, pt-BR): {n_en}, {n_pt}"
        );
    }

    #[test]
    fn portugues_mantem_espacos_e_partes() {
        set(Lang::PtBr);
        assert_eq!(tr(" fold pool  "), " recolher pool  ");
        assert_eq!(tr("game · idle"), "jogo · ocioso");
        assert_eq!(tr("session · asleep"), "sessão · repouso");
        assert_eq!(tr("disconnected: Ethernet"), "desconectadas: Ethernet");
        assert_eq!(tr("limited by "), "limitado pela ");
        assert_eq!(tr("total 80s · 16 logical"), "total 80s · 16 lógicos");
        assert_eq!(tr("12 processes"), "12 processos");
        assert_eq!(tr("deadlock.exe"), "deadlock.exe");
        assert_eq!(tr("NVML: Unknown Error"), "NVML: Unknown Error");
        assert_eq!(tr("   "), "   ");
        assert_eq!(decimal("1.5 GB".into()), "1,5 GB");
        // Chave com " · " dentro de um título montado vale inteira.
        assert_eq!(
            tr("from row 5 · session min · max (r resets)"),
            "a partir da linha 5 · sessão mín · máx (r zera)"
        );
        assert_eq!(tr("min 0% · max 99%"), "mín 0% · máx 99%");
        assert_eq!(tr("! 3 sources failing "), "! 3 fontes com falha ");
        assert_eq!(tr("F: Pool (5 members)"), "F: Pool (5 membros)");
        assert_eq!(tr("gpu 1/2 processes"), "processos da gpu 1/2");
        assert_eq!(
            tr("S=sys P=page  [d] fold pool"),
            "S=sis P=pag  [d] recolher pool"
        );
        assert_eq!(tr("p, space"), "p, espaço");
        assert_eq!(tr("adapter  3D/compute "), "adaptador  3D/compute ");
        assert_eq!(tr("memory activity "), "atividade da memória ");
        set(Lang::EnUs);
    }

    /// Entrada que não muda nada só custaria uma alocação por quadro.
    #[test]
    fn sem_entradas_identicas() {
        for (en, pt) in PT_BR.iter().chain(SUFFIXES) {
            assert_ne!(en, pt);
        }
        // Prefixos idênticos só para traduzir o resto ("zoom: disks").
        for (en, pt) in PREFIXES {
            assert!(en != pt || *en == "zoom: ", "{en}");
        }
    }

    /// Chave com espaços de alinhamento (3 ou mais seguidos: cabeçalho de colunas): a tradução tem o mesmo
    /// comprimento, senão as colunas de baixo deixam de bater com o cabeçalho.
    #[test]
    fn cabecalhos_alinhados_tem_o_mesmo_comprimento() {
        for (en, pt) in PT_BR.iter().filter(|(en, _)| en.contains("   ")) {
            assert_eq!(en.chars().count(), pt.chars().count(), "{en:?} -> {pt:?}");
        }
    }

    /// Toda chave aparece uma vez (uma repetida esconderia a outra tradução).
    #[test]
    fn chaves_unicas() {
        let mut keys: Vec<&str> = PT_BR.iter().map(|(k, _)| *k).collect();
        keys.sort_unstable();
        let n = keys.len();
        keys.dedup();
        assert_eq!(keys.len(), n);
    }

    /// Todo estado neutro fixo do código de produção tem tradução: sem ela, a interface em pt-BR
    /// mostra o texto em inglês sem aviso. Lê os fontes (`neutral("…")` e `Neutral("…")`) fora
    /// dos módulos de teste.
    #[test]
    fn estados_neutros_de_producao_tem_traducao() {
        fn sources(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
            for e in std::fs::read_dir(dir).expect("src").flatten() {
                let p = e.path();
                if p.is_dir() {
                    sources(&p, out);
                } else if p.extension().is_some_and(|x| x == "rs") {
                    out.push(p);
                }
            }
        }
        let mut files = Vec::new();
        sources(
            &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src"),
            &mut files,
        );
        set(Lang::PtBr);
        let mut untranslated = Vec::new();
        for f in &files {
            let name = f.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if matches!(name, "tests.rs" | "fuzz.rs" | "probe_tests.rs") {
                continue;
            }
            let text = std::fs::read_to_string(f).expect("fonte");
            let prod = text
                .split(
                    "#[cfg(test)]
mod ",
                )
                .next()
                .unwrap_or("");
            for pat in ["neutral(\"", "Neutral(\""] {
                for (i, _) in prod.match_indices(pat) {
                    let rest = &prod[i + pat.len()..];
                    let Some(end) = rest.find('"') else { continue };
                    let lit = &rest[..end];
                    if tr(lit) == lit {
                        untranslated.push(format!("{name}: {lit}"));
                    }
                }
            }
        }
        set(Lang::EnUs);
        assert!(files.len() > 30, "fontes não encontrados: {}", files.len());
        assert!(
            untranslated.is_empty(),
            "sem tradução pt-BR: {untranslated:#?}"
        );
    }

    #[test]
    fn codigos() {
        assert_eq!(Lang::from_code("pt-BR"), Some(Lang::PtBr));
        assert_eq!(Lang::from_code("en-US").map(Lang::code), Some("en-US"));
        assert_eq!(Lang::from_code("pt"), None);
    }

    #[test]
    fn proc_path_errors_translate_in_pt_br() {
        set(Lang::PtBr);
        for msg in [
            "location opened: app.exe",
            "System has no executable file",
            "process changed: select it again",
            "app.exe (PID 42) already exited",
            "app.exe has no executable file on a drive",
            "app.exe: unexpected path",
            "app.exe: the executable file no longer exists",
            "Windows folder not found",
            "location opener panicked",
        ] {
            let translated = tr(msg);
            assert_ne!(translated, msg, "missing pt-BR translation for {msg:?}");
        }
        set(Lang::EnUs);
    }
}

#[cfg(test)]
mod properties {
    use super::*;
    use proptest::prelude::*;

    fn keys() -> Vec<&'static str> {
        let mut k: Vec<&'static str> = PT_BR
            .iter()
            .map(|&(en, _)| en)
            .filter(|en| !en.is_empty() && en.trim() == *en)
            .collect();
        k.sort_unstable();
        k
    }

    proptest! {
        /// English is the key: in en-US every text comes back unchanged.
        #[test]
        fn english_is_the_identity(s in "\\PC*") {
            set(Lang::EnUs);
            prop_assert_eq!(tr(&s), s.as_str());
        }

        /// In pt-BR the padding around a text survives the translation, translated or not.
        #[test]
        fn pt_br_keeps_the_padding(lead in " {0,3}", core in "\\PC*", trail in " {0,3}") {
            set(Lang::PtBr);
            let s = format!("{lead}{core}{trail}");
            let out = tr(&s);
            prop_assert!(out.starts_with(lead.as_str()), "{:?} -> {:?}", s, out);
            prop_assert!(out.ends_with(trail.as_str()), "{:?} -> {:?}", s, out);
        }

        /// A table key with padding translates to the padded table entry.
        #[test]
        fn pt_br_translates_padded_keys(i in any::<prop::sample::Index>(), lead in " {0,3}", trail in " {0,3}") {
            set(Lang::PtBr);
            let keys = keys();
            let key = keys[i.index(keys.len())];
            let s = format!("{lead}{key}{trail}");
            let expected = format!("{lead}{}{trail}", table()[key]);
            prop_assert_eq!(tr(&s), expected.as_str());
        }
    }
}
