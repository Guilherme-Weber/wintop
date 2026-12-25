//! Dados coletados (snapshots) e o estado de cada métrica.
//!
//! Regra do projeto: toda métrica aparece. Sem dado, ela carrega o motivo: um estado neutro
//! (listado em `docs/metrics.md`, ex.: "desconectada") ou uma falha (exibida em vermelho).

use std::borrow::Cow;
use std::fmt;
use std::sync::Arc;
use std::time::Duration;

/// Texto do motivo: quase sempre um literal fixo (emprestado, sem alocar a cada coleta); só
/// causas montadas em execução (código de erro, nome) alocam.
pub type Reason = Cow<'static, str>;

/// Por que uma métrica está sem valor.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Missing {
    /// Estado previsto no inventário (não é erro).
    Neutral(Reason),
    /// Falha da fonte, com a causa.
    Fail(Reason),
}

impl fmt::Display for Missing {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Neutral(s) | Self::Fail(s) => f.write_str(s),
        }
    }
}

pub type Metric<T> = Result<T, Missing>;

pub fn fail<T>(cause: impl Into<Reason>) -> Metric<T> {
    Err(Missing::Fail(cause.into()))
}

pub fn neutral<T>(state: impl Into<Reason>) -> Metric<T> {
    Err(Missing::Neutral(state.into()))
}

/// Contagens do sistema (`GetPerformanceInfo`).
#[derive(Clone, Copy, Debug, Default)]
pub struct Counts {
    pub processes: u32,
    pub threads: u32,
    pub handles: u32,
}

/// Topologia da CPU (`GetLogicalProcessorInformationEx`). Caches em bytes, somados por nível.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Topology {
    pub sockets: u32,
    pub cores: u32,
    pub logical: u32,
    pub l1: u64,
    pub l2: u64,
    pub l3: u64,
}

#[derive(Clone, Debug)]
pub struct Cpu {
    pub name: Metric<String>,
    pub topology: Metric<Topology>,
    pub base_mhz: Metric<u32>,
    pub virtualization: Metric<bool>,
    /// Uso total, 0-100.
    pub usage: Metric<f64>,
    /// Uso por processador lógico, na ordem (grupo, número), 0-100.
    pub per_logical: Metric<Vec<f64>>,
    /// Tempo de kernel por lógico, na mesma ordem, 0-100 (parte de `per_logical`).
    pub kernel_per_logical: Metric<Vec<f64>>,
    /// Parcela do tempo total gasta em modo kernel, 0-100.
    pub kernel: Metric<f64>,
    /// Clock médio (MHz).
    pub freq_mhz: Metric<f64>,
    /// Clock efetivo de cada lógico (MHz), na ordem de `per_logical`.
    pub freq_per_logical: Metric<Vec<f64>>,
    pub counts: Metric<Counts>,
    pub uptime: Duration,
}

/// Compressão de memória do Windows (`SystemStoreInformation`, subclasse 22):
/// bytes físicos em RAM ocupados pelo store e estimativa do tamanho original antes da compressão.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CompressedMemory {
    /// Bytes físicos em RAM ocupados pela memória comprimida (`WorkingSetSize`).
    pub compressed: u64,
    /// Estimativa do tamanho original (descomprimido) dos dados comprimidos em RAM.
    pub uncompressed: u64,
}

/// Hardware de RAM lido do SMBIOS (Type 17, estático por boot).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryHardware {
    /// Geração (ex.: "DDR4", "DDR5", "LPDDR5").
    pub kind: &'static str,
    /// Velocidade configurada (ou máxima, se a configurada não for informada), em MT/s.
    pub speed_mt: Option<u32>,
    /// Slots ocupados e total de slots na placa-mãe.
    pub slots_used: u32,
    pub slots_total: u32,
    /// Formato (ex.: "DIMM", "SODIMM").
    pub form_factor: Option<&'static str>,
}

#[derive(Clone, Debug)]
pub struct Memory {
    pub total: Metric<u64>,
    pub used: Metric<u64>,
    pub commit: Metric<(u64, u64)>,
    /// Pico de memória confirmada desde o boot (`GetPerformanceInfo.CommitPeak`), bytes.
    pub commit_peak: Metric<u64>,
    /// Memória comprimida em RAM e tamanho original (descomprimido) estimado.
    pub compressed: Metric<CompressedMemory>,
    /// Standby + Modified (igual ao "Em cache" do Gerenciador de Tarefas).
    pub cached: Metric<u64>,
    /// As duas partes do "em cache": standby (livre para reuso) e modificada (a gravar).
    pub standby: Metric<u64>,
    pub modified: Metric<u64>,
    pub paged_pool: Metric<u64>,
    pub nonpaged_pool: Metric<u64>,
    /// Arquivo de paginação (usado e total, em bytes).
    pub pagefile_usage: Metric<(u64, u64)>,
    /// Paginação real em disco: `(páginas lidas/s, páginas gravadas/s)`.
    pub paging: Metric<(f64, f64)>,
    /// Hardware de RAM (SMBIOS Type 17, estático por boot).
    pub hardware: Metric<MemoryHardware>,
    /// RAM reservada pelo hardware (`GetPhysicallyInstalledSystemMemory - total`, bytes).
    pub hardware_reserved: Metric<u64>,
    /// Páginas defeituosas marcadas pelo kernel (`SystemMemoryListInformation.BadPageCount`).
    pub bad_pages: Metric<u64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Bus {
    Sata,
    Nvme,
    Spaces,
    Usb,
    Sas,
    Raid,
    Virtual,
    Other(u32),
}

impl Bus {
    pub fn from_raw(v: u32) -> Self {
        match v {
            7 => Self::Usb,
            8 => Self::Raid,
            10 => Self::Sas,
            11 => Self::Sata,
            14 => Self::Virtual,
            16 => Self::Spaces,
            17 => Self::Nvme,
            n => Self::Other(n),
        }
    }
}

impl fmt::Display for Bus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Sata => f.write_str("SATA"),
            Self::Nvme => f.write_str("NVMe"),
            Self::Spaces => f.write_str("Spaces"),
            Self::Usb => f.write_str("USB"),
            Self::Sas => f.write_str("SAS"),
            Self::Raid => f.write_str("RAID"),
            Self::Virtual => f.write_str("Virtual"),
            Self::Other(n) => write!(f, "bus {n}"),
        }
    }
}

#[derive(Clone, Debug)]
pub struct Disk {
    /// Número do disco físico (`\\.\PhysicalDriveN`).
    pub number: u32,
    pub model: Metric<String>,
    pub bus: Metric<Bus>,
    /// `true` = SSD (sem penalidade de busca).
    pub ssd: Metric<bool>,
    /// Bytes.
    pub capacity: Metric<u64>,
    pub pool_member: Metric<bool>,
    /// Letras das unidades (ex.: `["C:"]`); membros do pool não têm letra.
    pub letters: Vec<String>,
    /// Espaço (livre, total) em bytes somado dos volumes com letra deste disco; neutro sem
    /// volume com letra (membro do pool, disco sem partição montada).
    pub free: Metric<(u64, u64)>,
    pub system: bool,
    pub pagefile: bool,
    /// Tempo ativo, 0-100.
    pub active: Metric<f64>,
    /// Bytes por segundo.
    pub read: Metric<f64>,
    pub write: Metric<f64>,
    /// Tempo médio de resposta, em segundos.
    pub response: Metric<f64>,
    /// Transferências por segundo (leituras + gravações) e pedidos na fila agora.
    pub iops: Metric<f64>,
    pub queue: Metric<u32>,
}

/// Detalhes de uma interface Wi-Fi conectada (Native Wi-Fi API / `wlanapi.dll`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WifiInfo {
    /// Nome da rede (SSID); vazio quando oculto.
    pub ssid: String,
    /// Padrão Wi-Fi ("Wi-Fi 4", "Wi-Fi 5", "Wi-Fi 6", "Wi-Fi 6E", "Wi-Fi 7" ou "802.11...").
    pub standard: &'static str,
    /// Banda ("2.4 GHz", "5 GHz", "6 GHz"), quando conhecida pelo canal/frequência.
    pub band: Option<&'static str>,
    /// Número do canal (ex.: 149).
    pub channel: Option<u32>,
    /// Qualidade do sinal (0–100%).
    pub signal_pct: u32,
    /// RSSI em dBm (ex.: -40), quando informado pelo driver.
    pub rssi_dbm: Option<i32>,
    /// Taxas negociadas (TX, RX) em bits/s.
    pub tx_rate_bps: u64,
    pub rx_rate_bps: u64,
    /// Segurança ("WPA2", "WPA3", "Open", ...).
    pub security: &'static str,
}

#[derive(Clone, Debug)]
pub struct Nic {
    pub alias: String,
    pub description: String,
    /// bit/s.
    pub link: Metric<u64>,
    /// bit/s.
    pub send: Metric<f64>,
    pub recv: Metric<f64>,
    /// Pacotes com erro desde que a interface subiu: (entrada, saída).
    pub errors: Metric<(u64, u64)>,
    /// Detalhes do Wi-Fi quando é interface 802.11 conectada; `None` em Ethernet/desconectada.
    pub wifi: Option<WifiInfo>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Fan {
    pub percent: Metric<u32>,
    pub rpm: Metric<u32>,
}

#[derive(Clone, Debug)]
pub struct Gpu {
    /// Posição na lista do wintop (as GPUs do NVML, na ordem dele, e depois as só do DXGI).
    pub index: u32,
    /// GPU sem NVML (AMD sem ADLX, Intel, ou NVIDIA com o NVML em falha): o motivo, que vale
    /// para todos os campos de telemetria (a interface mostra uma linha em vez de repetir em
    /// cada um). Uso, encode, decode e VRAM vêm do DXGI e do PDH.
    pub no_nvml: Option<Missing>,
    /// `true` em APUs integradas da AMD, onde a leitura de potência do driver corresponde ao
    /// pacote inteiro da APU (CPU + GPU + SoC), não apenas à GPU.
    pub power_is_apu: bool,
    pub name: Metric<String>,
    pub driver: Metric<String>,
    pub vbios: Metric<String>,
    pub usage: Metric<u32>,
    pub mem_activity: Metric<u32>,
    /// VRAM dedicada do WDDM (PDH, igual ao Gerenciador de Tarefas) e total do NVML, bytes.
    pub dedicated: Metric<(u64, u64)>,
    /// Memória compartilhada usada (PDH) e limite (DXGI), bytes.
    pub shared: Metric<(u64, u64)>,
    /// Frame buffer físico pelo NVML: usada, livre, reservada, total (bytes).
    pub physical: Metric<[u64; 4]>,
    pub temp: Metric<u32>,
    pub temp_slowdown: Metric<u32>,
    /// Thermal margin in °C to the GPU maximum operating temperature (`nvmlDeviceGetMarginTemperature`
    /// on NVIDIA, the `nvidia-smi` T.Limit; slowdown starts 2 °C past it; neutral when
    /// unsupported by the driver/vendor).
    pub temp_margin: Metric<i32>,
    /// Clocks em MHz: atual e máximo.
    pub clock_graphics: Metric<(u32, u32)>,
    pub clock_sm: Metric<(u32, u32)>,
    pub clock_mem: Metric<(u32, u32)>,
    pub clock_video: Metric<(u32, u32)>,
    /// Watts: atual e limite.
    pub power: Metric<(f64, f64)>,
    pub fans: Metric<Vec<Fan>>,
    /// Geração e largura atuais do link.
    pub pcie_link: Metric<(u32, u32)>,
    pub encoder: Metric<u32>,
    pub decoder: Metric<u32>,
    /// `true` quando o driver expõe uma engine de vídeo unificada (`Video Codec`, caso da AMD VCN)
    /// em vez de encode e decode separados.
    pub unified_video: bool,
    /// Engine mais usada fora o 3D e as de vídeo (PDH do adaptador): tipo ("Copy",
    /// "Compute_0"...) e uso, 0-100.
    pub other_engine: Metric<(String, u32)>,
    /// Segunda engine mais usada fora o 3D e as de vídeo (usada no 3º gráfico quando o vídeo é
    /// unificado).
    pub other_engine_2: Metric<(String, u32)>,
    pub pstate: Metric<u32>,
    pub throttle: Metric<Vec<&'static str>>,
}

/// Leituras da thread lenta por GPU: PCIe TX/RX em bytes/s.
#[derive(Clone, Debug, PartialEq)]
pub struct GpuSlow {
    pub index: u32,
    pub pcie_tx: Metric<u64>,
    pub pcie_rx: Metric<u64>,
    /// VRAM dedicada por categoria (como o gputaskman).
    pub vram: Metric<VramBreakdown>,
    /// Memória compartilhada da GPU por categoria (`\GPU Process Memory(*)\Shared Usage`).
    pub shared: Metric<VramBreakdown>,
    /// Processes with VRAM or engine usage (only with the GPU tab visible; `None` outside it).
    /// Shared with the UI without copying the list.
    pub procs: Option<Arc<Metric<Vec<GpuProc>>>>,
}

/// Um processo na GPU (aba GPU).
#[derive(Clone, Debug, PartialEq)]
pub struct GpuProc {
    pub pid: u32,
    pub name: String,
    /// VRAM local (dedicada), não local (na RAM) e confirmada, bytes.
    pub local: u64,
    pub non_local: u64,
    pub committed: u64,
    /// Paginada pré-calculada em GPUs UMA (onde `local`/`non_local` exibem `Dedicated`/`Shared`,
    /// mas `paged` continua sendo `committed - wddm_local - wddm_non_local`).
    pub paged_override: Option<u64>,
    /// Uso por tipo de engine ("3D", "Copy", "VideoEncode", "Compute_0"...), 0-100; `Err` =
    /// ainda sem taxa (aba recém-aberta) ou falha do contador.
    pub engines: Metric<Vec<(String, f64)>>,
}

impl GpuProc {
    /// Memória paginada: o confirmado que não está nem na VRAM nem na RAM compartilhada.
    pub fn paged(&self) -> u64 {
        self.paged_override.unwrap_or_else(|| {
            self.committed
                .saturating_sub(self.local)
                .saturating_sub(self.non_local)
        })
    }
}

/// Um processo (aba Processos; RAM e CPU da aba GPU).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Proc {
    pub pid: u32,
    pub parent: u32,
    pub name: String,
    /// Instante de criação (FILETIME, 100 ns): identifica o processo mesmo com PID reaproveitado.
    pub create: u64,
    /// % do sistema inteiro (todos os lógicos), como o Task Manager.
    pub cpu: f64,
    /// Working set privado (coluna "Memory" do Task Manager), bytes.
    pub mem: u64,
    /// Bytes privados confirmados.
    pub commit: u64,
    pub threads: u32,
    pub handles: u32,
    /// Bytes por segundo (todo I/O do processo: disco, rede e cache).
    pub io_read: f64,
    pub io_write: f64,
    /// Real disk bytes/s (`DiskCounters` from `SystemFullProcessInformation` class 148).
    pub disk_read: f64,
    pub disk_write: f64,
    /// Cumulative CPU time (user / kernel, 100 ns units).
    pub user_time: u64,
    pub kernel_time: u64,
    /// Peak working set and current virtual size (bytes).
    pub peak_ws: u64,
    pub virtual_size: u64,
    /// Hard page faults count (`HardFaultCount`).
    pub hard_faults: u32,
    /// Kernel base priority (`BasePriority`).
    pub base_priority: i32,
    /// Windows session ID (`SessionId`).
    pub session_id: u32,
    /// Cumulative total I/O bytes (read + write, including cache/network).
    pub io_read_total: u64,
    pub io_write_total: u64,
    /// Cumulative real disk bytes from class 148 (`None` when falling back to class 5).
    pub disk_read_total: Option<u64>,
    pub disk_write_total: Option<u64>,
    /// Context switch count from class 148.
    pub ctx_switches: Option<u64>,
    /// Account name (`DOMAIN\user` or SID string), shared across processes via `Arc<str>`.
    pub user: Option<std::sync::Arc<str>>,
    /// Store/MSIX package full name from class 148, when present.
    pub package: Option<String>,
    /// Executable path (class 148 `ImageName`, as a DOS path when a drive letter maps its
    /// volume); `None` with the class 5 fallback and for kernel processes (System, Registry).
    pub path: Option<String>,
    /// Network bytes per second, `(received, sent)`, without the traffic of this machine with
    /// itself; `None` when not collected (columns hidden) or without a reading yet.
    pub net: Option<(f64, f64)>,
    /// Active TCP + UDP sockets owned by this PID (`GetExtendedTcpTable`/`GetExtendedUdpTable`,
    /// zero process handles).
    pub connections: Option<u32>,
}

impl Proc {
    /// Short account name for the `User` table column (`DOMAIN\user` -> `user`).
    pub fn short_user(&self) -> Option<&str> {
        self.user
            .as_deref()
            .map(|u| u.rsplit_once('\\').map_or(u, |(_, name)| name))
    }

    /// Combined real disk transfer rate (bytes/s).
    pub fn disk_rate(&self) -> f64 {
        self.disk_read + self.disk_write
    }
}

/// Which tabs with their own collection are visible (the engine only collects what is shown).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct View {
    pub procs: bool,
    pub gpu: bool,
    /// The Processes tab shows the `Conns` column: only then the socket tables are read.
    pub conns: bool,
    /// The Processes tab shows the network columns: only then the ETW network session runs.
    pub net: bool,
    /// Something on screen needs the class 148 process fields (user, disk, path, package): the
    /// Processes tab, or the GPU tab with its `Path` column or detail drawer. Otherwise the
    /// lighter class 5 list is read.
    pub full_procs: bool,
}

/// Categoria de uso da VRAM.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VramKind {
    /// O jogo que o RTSS acompanha (a interface separa pelo PID; o coletor não sabe qual é).
    Game,
    App,
    Compositor,
    Browser,
    System,
    Kernel,
    Free,
}

impl VramKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Game => "game",
            Self::App => "app",
            Self::Compositor => "compositor",
            Self::Browser => "browser",
            Self::System => "system",
            Self::Kernel => "kernel",
            Self::Free => "free",
        }
    }
}

/// VRAM local de um processo.
#[derive(Clone, Debug, PartialEq)]
pub struct VramProc {
    pub pid: u32,
    pub name: String,
    pub local: u64,
    pub kind: VramKind,
}

/// VRAM dedicada dividida por categoria; processos do maior para o menor.
#[derive(Clone, Debug, PartialEq)]
pub struct VramBreakdown {
    pub total: u64,
    pub used: u64,
    /// Na ordem de exibição: app, compositor, browser, system, kernel, free (o jogo é separado
    /// do "app" pela interface, que sabe o PID dele).
    pub segments: Vec<(VramKind, u64)>,
    pub processes: Vec<VramProc>,
}

/// Sensores da CPU pelo PawnIO (AMD: `AMDFamily17`; Intel: `IntelMSR`).
#[derive(Clone, Debug)]
pub struct CpuSensors {
    /// Nome da leitura principal: "Tctl" (AMD) ou "Package" (Intel).
    pub label: &'static str,
    /// Nome das zonas quando falham: "CCD" (AMD) ou "Core" (Intel).
    pub zone: &'static str,
    /// Limite térmico para as cores e o termômetro (95 °C na AMD; TjMax na Intel).
    pub limit: f64,
    /// Leitura principal em °C (Tctl na AMD; maior pacote na Intel).
    pub tctl: Metric<f64>,
    /// (nome, °C) por zona: "CCD1".. na AMD, "Core 0".. (e "Package n" com vários soquetes) na
    /// Intel.
    pub ccds: Metric<Vec<(String, f64)>>,
    /// Watts.
    pub package_power: Metric<f64>,
}

impl CpuSensors {
    /// Sensores da AMD (Tctl e CCDs; limite de 95 °C).
    pub fn amd(
        tctl: Metric<f64>,
        ccds: Metric<Vec<(String, f64)>>,
        package_power: Metric<f64>,
    ) -> Self {
        Self {
            label: "Tctl",
            zone: "CCD",
            limit: 95.0,
            tctl,
            ccds,
            package_power,
        }
    }
}

/// Temperatura de um disco (thread lenta).
#[derive(Clone, Debug, PartialEq)]
pub struct DiskTemp {
    pub number: u32,
    /// Modelo do disco lido (confere com `Disk::model` antes de exibir).
    pub model: Option<String>,
    /// °C.
    pub celsius: Metric<i16>,
    /// De onde veio: "native", "SMART 194", "SMART 190", "pool members".
    pub source: &'static str,
    /// Previsão de falha do SMART: `Ok(true)` = o disco prevê falha próxima.
    pub health: Metric<bool>,
    /// Storage Spaces member: number of the virtual disk it belongs to. `None` = not a member.
    pub space: Option<Metric<u32>>,
}

/// De onde vêm os frames do jogo.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrameSource {
    /// ETW: DXGI `Present_Start` do jogo (exato; D3D10/11/12).
    Etw,
    /// Pipe de frametime do RTSS (exato; qualquer API, só para jogos abertos depois do wintop).
    Pipe,
    /// Amostras da Shared Memory do RTSS (aproximado).
    Approx,
}

/// Frame generation (DLSS FG) detectado pelos marcadores Reflex.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FrameGen {
    /// Frames reais (simulados pelo jogo) no último segundo.
    pub real_fps: f64,
    /// Frames apresentados por frame real (2x, 3x, 4x), quando o jogo informa.
    pub multiplier: Option<u32>,
    /// Razão efetiva (apresentados / reais) no último segundo (MFG dinâmico).
    pub effective: Option<f64>,
}

impl FrameGen {
    /// Texto do multiplicador ("4x", ou razão efetiva como "2.5x" no MFG dinâmico).
    pub fn ratio_text(&self) -> Option<String> {
        if let Some(r) = self.effective.filter(|r| r.is_finite() && *r >= 1.5) {
            if let Some(m) = self.multiplier
                && (r - f64::from(m)).abs() < 0.2
            {
                return Some(format!("{m}x"));
            }
            if (r - r.round()).abs() < 0.15 {
                return Some(format!("{}x", r.round() as u32));
            }
            return Some(format!("{}x", crate::fmt::num(r, 1)));
        }
        self.multiplier.map(|m| format!("{m}x"))
    }
}

/// Jogo acompanhado pelo RTSS.
#[derive(Clone, Debug, PartialEq)]
pub struct Game {
    pub pid: u32,
    pub name: String,
    pub api: &'static str,
    pub resolution: Metric<(u32, u32)>,
    pub source: FrameSource,
    /// FPS apresentado (com frame gen, inclui os frames gerados).
    pub fps: Metric<f64>,
    /// Frame gen ativo: FPS real e multiplicador. `None`: sem frame gen (ou jogo sem Reflex).
    pub framegen: Option<FrameGen>,
    /// Frametime no último segundo, em ms: médio, mínimo e máximo.
    pub frametime: Metric<(f64, f64, f64)>,
    /// 1% e 0,1% low em FPS (janela de 60 s).
    pub lows: Metric<(f64, f64)>,
    /// Tempo de GPU ativo e frame de GPU, em ms.
    pub gpu_time: Metric<(f64, f64)>,
    /// CPU busy and CPU wait (Present duration) averaged over the last 1 s, in ms (DXGI ETW
    /// `Present_Start`/`Present_Stop`, PresentMon definitions). `None` when not on DXGI ETW.
    pub cpu_time: Option<(f64, f64)>,
    /// Approximate render latency (`SIMULATION_START` -> `PRESENT_END`) averaged over the last
    /// 1 s, in ms (NVIDIA Reflex PCL markers; excludes display scanout). `None` without Reflex.
    pub render_latency_ms: Option<f64>,
    /// "GPU" ou "CPU": quem limita o frame.
    pub bound: Metric<&'static str>,
    /// Pior frametime (ms) desde a publicação anterior: o gráfico de frametime usa este (a
    /// janela de 1 s repetiria o mesmo engasgo em várias publicações). `None`: sem frames novos.
    pub peak_ms: Option<f64>,
}

impl Game {
    /// Valores da Shared Memory (jogo aberto antes do wintop, sem ETW): aproximados.
    #[cfg(test)]
    pub fn approx(&self) -> bool {
        self.source == FrameSource::Approx
    }
}

/// Estado do RTSS e do jogo (thread do RTSS, a cada 250 ms).
#[derive(Clone, Debug, PartialEq)]
pub struct Fps {
    /// RTSS rodando (versão da Shared Memory).
    pub rtss: Metric<std::sync::Arc<str>>,
    /// Pipe de frametime: quantas instâncias e clientes conectados.
    pub pipe: Metric<(usize, usize)>,
    /// Sessão ETW dos frames (DXGI + Reflex).
    pub etw: Metric<&'static str>,
    pub game: Metric<Game>,
    /// PIDs com o hook do RTSS (apps 3D, possivelmente jogos com anticheat): a leitura de
    /// módulos sob demanda nunca abre estes processos.
    pub hooked: Vec<u32>,
}

/// Estado da bateria e fonte de energia (notebooks; `None` em desktops sem bateria).
#[derive(Clone, Debug, PartialEq)]
pub struct Battery {
    /// `true` quando ligado na tomada (AC).
    pub ac_online: bool,
    /// Carga atual em 0–100%.
    pub percent: Option<u8>,
    pub charging: bool,
    pub discharging: bool,
    /// Taxa em Watts (positiva = carregando, negativa = descarregando); `None` quando indisponível.
    pub rate_w: Option<f64>,
    /// Tempo estimado restante em segundos (na bateria); `None` no AC ou desconhecido.
    pub remaining_secs: Option<u32>,
}

/// Consumo do próprio wintop.
#[derive(Clone, Debug)]
pub struct OwnUsage {
    /// % do sistema inteiro (todos os processadores lógicos).
    pub cpu: Metric<f64>,
    /// Working set privado (a coluna "Memory" do Task Manager), bytes.
    pub private_ws: Metric<u64>,
    /// Memória confirmada (privada), bytes.
    pub commit: Metric<u64>,
}

/// Uma coleta da thread rápida.
#[derive(Clone, Debug)]
pub struct Fast {
    pub cpu: Metric<Cpu>,
    pub cpu_sensors: Metric<CpuSensors>,
    pub memory: Metric<Memory>,
    pub disks: Metric<Vec<Disk>>,
    pub nics: Metric<Vec<Nic>>,
    pub gpus: Metric<Vec<Gpu>>,
    /// Bateria / AC (`Ok(None)` em desktops sem bateria).
    pub battery: Metric<Option<Battery>>,
    pub own: Metric<OwnUsage>,
    /// Quanto a coleta levou.
    pub took: Duration,
}

/// Uma coleta da thread lenta.
#[derive(Clone, Debug)]
pub struct Slow {
    pub gpus: Metric<Vec<GpuSlow>>,
    pub disk_temps: Metric<Vec<DiskTemp>>,
    /// Processes (only with the Processes or GPU tab visible; `None` outside them). Shared with
    /// the UI without copying the list.
    pub procs: Option<Arc<Metric<Vec<Proc>>>>,
    /// Working set privado (bytes) do jogo em foco (`(pid, bytes)`), via `SystemProcessInformation`.
    pub game_ram: Option<(u32, u64)>,
    /// State of the socket tables behind the `Conns` column (`None`: not read, column hidden).
    pub proc_conns: Option<Metric<()>>,
    /// State of the ETW session behind the network columns (`None`: not started, columns hidden).
    pub proc_net: Option<Metric<()>>,
    pub took: Duration,
}

impl Fast {
    /// Todas as fontes com a mesma falha (a thread parou).
    pub fn failed(cause: impl Into<Reason>) -> Self {
        let m = Missing::Fail(cause.into());
        Self {
            cpu: Err(m.clone()),
            cpu_sensors: Err(m.clone()),
            memory: Err(m.clone()),
            disks: Err(m.clone()),
            nics: Err(m.clone()),
            gpus: Err(m.clone()),
            battery: Err(m.clone()),
            own: Err(m),
            took: Duration::ZERO,
        }
    }
}

impl Slow {
    /// Todas as fontes com a mesma falha (a thread parou).
    pub fn failed(cause: impl Into<Reason>) -> Self {
        let m = Missing::Fail(cause.into());
        Self {
            gpus: Err(m.clone()),
            disk_temps: Err(m.clone()),
            procs: Some(Arc::new(Err(m))),
            game_ram: None,
            proc_conns: None,
            proc_net: None,
            took: Duration::ZERO,
        }
    }
}
