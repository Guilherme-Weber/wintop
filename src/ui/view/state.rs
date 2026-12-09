//! Estado da interface: últimas coletas, histórico dos gráficos, extremos da sessão e seleção.

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;

use ratatui::layout::Rect;

use super::disks::pool_folded;
use super::gpu::busiest_engine;
use super::gpu_tab::{self, GpuSort};
use super::procs_tab::{self, ProcSort};
use super::table::{TableOps, TableState};
use crate::model::{Disk, DiskTemp, Fast, Fps, Gpu, GpuProc, GpuSlow, Metric, Proc, Slow, View};

/// Preferências que a interface muda e grava no `config.toml` (o resto do config só é lido).
/// O laço de eventos compara antes e depois de cada tecla ou clique para gravar e avisar o motor.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Prefs {
    pub interval_ms: u64,
    pub theme: String,
    /// Recolhimento dos membros do Storage Space (`None` = automático).
    pub fold_pool: Option<bool>,
    pub show_game: bool,
}

/// Leitura de temperatura/SMART da thread lenta, ligada ao disco da coleta rápida.
#[derive(Clone, Copy)]
pub struct DiskReading<'a> {
    pub temp: &'a DiskTemp,
    /// O disco com o mesmo número na coleta rápida (`None` sem a lista rápida).
    pub disk: Option<&'a Disk>,
    /// A leitura é deste disco. Falso = outro disco no mesmo número (trocado): espera a
    /// releitura em vez de mostrar a temperatura do anterior.
    pub current: bool,
}

/// A leitura de temperatura é deste disco: mesmo número e, quando os dois modelos são
/// conhecidos, mesmo modelo (um modelo que falhou de um lado não esconde a temperatura).
fn same_disk(t: &DiskTemp, d: &Disk) -> bool {
    t.number == d.number
        && match (&t.model, &d.model) {
            (Some(a), Ok(b)) => a == b,
            _ => true,
        }
}
/// Amostras guardadas por série (cobre ~500 colunas de braille).
pub(super) const HISTORY: usize = 1000;

/// Sobreposição ativa que captura o teclado (exclusivas por construção).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Modal {
    #[default]
    None,
    /// Digitando o filtro (tecla `/`): as teclas vão para o texto.
    Filter,
    /// Janela de ajuda aberta (tecla `?`; qualquer tecla fecha).
    Help { offset: usize, max: usize },
    /// Encerrar processo pedido (tecla Del na aba Processos), à espera da confirmação.
    ConfirmEnd { pid: u32, name: String, create: u64 },
    /// Pergunta de atualização (versão nova encontrada) ou atualização em andamento.
    Update(UpdateUi),
}

/// Rolagem da aba Sensores: deslocamento atual, se houve corte e quantas linhas ficaram
/// além da última coluna (para `PgDn`/`End` avançarem sem passar do fim).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SensorScroll {
    pub offset: usize,
    pub overflow: bool,
    pub beyond: usize,
}

impl SensorScroll {
    pub fn scroll_up(&mut self, n: usize) {
        self.offset = self.offset.saturating_sub(n);
    }

    pub fn scroll_down(&mut self, n: usize) {
        if self.overflow {
            let step = if self.beyond > 0 {
                n.min(self.beyond)
            } else {
                n
            };
            self.offset = self.offset.saturating_add(step);
        }
    }

    pub fn home(&mut self) {
        self.offset = 0;
    }

    pub fn end(&mut self) {
        self.offset = self.offset.saturating_add(self.beyond);
    }

    pub(super) fn clamp(&mut self, total_rows: usize) -> usize {
        self.offset = self.offset.min(total_rows.saturating_sub(1));
        self.offset
    }

    pub(super) fn record(&mut self, beyond: usize) {
        self.overflow = beyond > 0;
        self.beyond = beyond;
    }
}

/// Mensagem curta de resultado de uma ação (ex.: encerrar processo ou falha de atualização).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Toast {
    pub text: String,
    pub err: bool,
    pub at: std::time::Instant,
}

/// Estado dos runtimes pedidos sob demanda para um processo na aba GPU.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RuntimeStatus {
    /// Leitura em andamento em thread dedicada.
    Reading,
    /// Resultado pronto (lista de runtimes ou motivo).
    Ready(Metric<Vec<&'static str>>),
}

/// Aba visível.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Tab {
    #[default]
    Overview,
    Processes,
    Gpu,
    Sensors,
}

/// Série com tamanho limitado.
#[derive(Default)]
pub struct Series(pub(super) VecDeque<f64>);

impl Series {
    pub fn push(&mut self, v: f64) {
        if self.0.len() == HISTORY {
            self.0.pop_front();
        }
        // NaN = coleta sem valor: lacuna no gráfico (um 0 falso pareceria uso zero).
        self.0
            .push_back(if v.is_finite() || v.is_nan() { v } else { 0.0 });
        // Mantém a fatia única contígua na escrita (1×/tick) para o desenho ler via `&self`.
        self.0.make_contiguous();
    }

    pub(super) fn values(&self) -> &[f64] {
        debug_assert!(self.0.as_slices().1.is_empty());
        self.0.as_slices().0
    }

    /// Maior valor entre as últimas `n` amostras.
    pub(super) fn max_of(&self, n: usize) -> f64 {
        let v = self.values();
        v[v.len().saturating_sub(n)..]
            .iter()
            .copied()
            .fold(0.0, f64::max)
    }

    /// Há ao menos um ponto finito na série inteira (falso quando só sobraram lacunas `NaN`).
    pub(super) fn has_finite(&self) -> bool {
        self.0.iter().any(|v| v.is_finite())
    }

    /// Há ao menos um ponto finito nas últimas `n` amostras (janela visível do gráfico).
    pub(super) fn has_finite_in(&self, n: usize) -> bool {
        let len = self.0.len();
        self.0
            .iter()
            .skip(len.saturating_sub(n))
            .any(|v| v.is_finite())
    }
}

/// Mínimo e máximo da sessão (zerados com `r`).
#[derive(Clone, Copy, Default)]
pub struct MinMax(Option<(f64, f64)>);

impl MinMax {
    fn update(&mut self, v: f64) {
        if !v.is_finite() {
            return;
        }
        self.0 = Some(match self.0 {
            None => (v, v),
            Some((lo, hi)) => (lo.min(v), hi.max(v)),
        });
    }

    pub(super) fn get(self) -> Option<(f64, f64)> {
        self.0
    }
}

/// Extremos da sessão de cada série exibida.
#[derive(Default)]
pub(super) struct Session {
    pub(super) cpu: MinMax,
    pub(super) tctl: MinMax,
    pub(super) cpu_power: MinMax,
    pub(super) gpu: MinMax,
    pub(super) gpu_temp: MinMax,
    pub(super) gpu_power: MinMax,
    pub(super) vram: MinMax,
    pub(super) gfx_clock: MinMax,
    pub(super) ram: MinMax,
    pub(super) commit: MinMax,
    pub(super) send: HashMap<String, MinMax>,
    pub(super) recv: HashMap<String, MinMax>,
    pub(super) fps: MinMax,
    pub(super) ft: MinMax,
    /// Aba Sensores: extremos de cada sensor numérico, pela chave "grupo/nome".
    pub(super) sensors: HashMap<super::sensors_tab::SensorId, MinMax>,
}

/// Estado da interface: os últimos dados, o histórico dos gráficos e os extremos da sessão.
#[derive(Default)]
pub struct State {
    pub fast: Option<Arc<Fast>>,
    pub slow: Option<Arc<Slow>>,
    pub fps: Option<Arc<Fps>>,
    pub interval_ms: u64,
    pub tab: Tab,
    /// Membros do Storage Space recolhidos: `None` = automático (recolhe se não couberem).
    pub fold_pool: Option<bool>,
    /// Relógio da barra de abas (vem de fora: o desenho é puro).
    pub clock: String,
    pub(super) cpu: Series,
    pub(super) cores: Vec<Series>,
    /// Tempo de kernel (total e por lógico), alinhado com `cpu` e `cores`.
    pub(super) cpu_kernel: Series,
    pub(super) cores_kernel: Vec<Series>,
    /// Histórico de cada GPU (todas, para a troca não começar vazia).
    pub(super) gpu: Vec<Series>,
    /// Encoder, decoder, atividade da memória, uso geral e a outra engine de cada GPU (grade
    /// ao lado do gráfico).
    /// Séries das engines por GPU: `[encoder/codec, decoder, memória, uso 3D, outra 1, outra 2]`.
    pub(super) gpu_video: Vec<[Series; 6]>,
    pub(super) disks: HashMap<u32, Series>,
    pub(super) send: HashMap<String, Series>,
    pub(super) recv: HashMap<String, Series>,
    pub(super) game_fps: Series,
    /// FPS real com frame gen (NaN sem frame gen), alinhado com `game_fps`.
    pub(super) game_real: Series,
    pub(super) game_ft: Series,
    /// FPS mais recente e o pior frametime (ms) desde o último tick da UI.
    pending_fps: Option<f64>,
    pending_ft: Option<f64>,
    pub(super) session: Session,
    /// Aba Processos: a última lista (só chega com a aba visível), cursor, ordem e filtro.
    pub procs: Option<Metric<Vec<Proc>>>,
    pub proc_table: TableState<ProcSort>,
    /// Árvore de processos (tecla `e`), sem filtro.
    pub proc_tree: bool,
    /// Áreas clicáveis do último desenho (mouse).
    pub hits: Hits,
    /// Caixa da aba Geral ampliada para a aba inteira (tecla `z`).
    zoom: Option<Zoom>,
    /// Esconder a caixa de jogo (FPS e frametime) na aba Geral (tecla `f`).
    hide_game: bool,
    /// Aba Sensores: deslocamento e estado de rolagem do último desenho.
    pub sensors: SensorScroll,
    pub filter: String,
    /// Aba GPU: processos da GPU exibida, cursor, ordem e runtimes pedidos (Enter), por PID.
    pub gpu_procs: Option<Metric<Vec<GpuProc>>>,
    pub gpu_table: TableState<GpuSort>,
    /// GPU exibida nas abas Geral e GPU (tecla `g`; posição na lista, 1ª se sumir).
    pub gpu_sel: usize,
    /// Tela congelada (tecla `p` ou Espaço): as coletas continuam, mas não entram na tela.
    pub paused: bool,
    /// Sobreposição ativa que captura o teclado (filtro, ajuda, confirmação ou atualização).
    pub modal: Modal,
    /// Mensagem curta de uma ação (fim de processo).
    pub toast: Option<Toast>,
    /// Do config (valem na hora quando o arquivo muda).
    pub frametime_alert_ms: f64,
    pub net_bytes: bool,
    /// Taxa de atualização do monitor principal (teto do gráfico de FPS); vem de fora.
    pub refresh_hz: Option<u32>,
    /// Tema atual (tecla `t`, gravado no config).
    pub theme_name: String,
    /// Aviso da configuração (arquivo com erro, gravação recusada), no rodapé.
    pub notice: Option<String>,
    /// Por PID, com o nome do processo lido (PID reaproveitado por outro não herda o resultado).
    pub runtimes: HashMap<u32, (String, RuntimeStatus)>,
}

impl State {
    pub fn new(interval_ms: u64) -> Self {
        Self {
            interval_ms,
            frametime_alert_ms: crate::config::DEFAULT_FRAMETIME_ALERT_MS,
            ..Default::default()
        }
    }

    /// Digitando o filtro (`/`): o teclado vai para o texto do filtro.
    pub fn is_filtering(&self) -> bool {
        matches!(self.modal, Modal::Filter)
    }

    /// Exibe a mensagem curta (`toast`) na tela até `TOAST_FOR`.
    pub fn show_toast(&mut self, text: impl Into<String>, err: bool, at: std::time::Instant) {
        self.toast = Some(Toast {
            text: text.into(),
            err,
            at,
        });
    }

    /// Expira a mensagem curta (`toast`) depois de `TOAST_FOR`; devolve `true` se ela sumiu
    /// (pede redesenho mesmo com a tela pausada).
    pub fn expire_toast(&mut self, now: std::time::Instant) -> bool {
        if let Some(t) = &self.toast
            && now.saturating_duration_since(t.at) >= TOAST_FOR
        {
            self.toast = None;
            return true;
        }
        false
    }

    /// Mínimo e máximo da sessão de um sensor numérico (aba Sensores).
    pub(in crate::ui) fn session_sensor(
        &self,
        id: super::sensors_tab::SensorId,
    ) -> Option<(f64, f64)> {
        self.session.sensors.get(&id).copied().and_then(MinMax::get)
    }

    /// Tecla `d`: inverte o recolhimento do pool que está na tela (no automático com mais de 12
    /// discos ele já começa recolhido: um aperto expande).
    pub fn toggle_fold_pool(&mut self) {
        let total = self
            .fast
            .as_ref()
            .and_then(|f| f.disks.as_ref().ok())
            .map_or(0, Vec::len);
        self.fold_pool = Some(!pool_folded(self, total));
    }

    pub fn zoom(&self) -> Option<Zoom> {
        self.zoom
    }

    pub fn set_zoom(&mut self, z: Option<Zoom>) {
        self.zoom = if self.hide_game && z == Some(Zoom::Game) {
            None
        } else {
            z
        };
    }

    pub fn cycle_zoom(&mut self) {
        self.zoom = Zoom::next(self.zoom, self.hide_game);
    }

    pub fn hide_game(&self) -> bool {
        self.hide_game
    }

    pub(super) fn active_table_mut(&mut self) -> Option<&mut dyn TableOps> {
        match self.tab {
            Tab::Processes => Some(&mut self.proc_table),
            Tab::Gpu => Some(&mut self.gpu_table),
            Tab::Overview | Tab::Sensors => None,
        }
    }

    /// Tecla `f`: esconde ou mostra a caixa de jogo (FPS e frametime) na aba Geral.
    pub fn toggle_game(&mut self) {
        self.set_hide_game(!self.hide_game);
    }

    /// Sem a caixa de jogo, o zoom não fica nela (a única regra das preferências).
    fn set_hide_game(&mut self, hide: bool) {
        self.hide_game = hide;
        if hide && self.zoom == Some(Zoom::Game) {
            self.zoom = None;
        }
    }

    /// As preferências atuais (o que a interface muda e grava no `config.toml`).
    pub fn prefs(&self) -> Prefs {
        Prefs {
            interval_ms: self.interval_ms,
            theme: self.theme_name.clone(),
            fold_pool: self.fold_pool,
            show_game: !self.hide_game,
        }
    }

    /// Aplica preferências (partida e `config.toml` editado com o wintop aberto).
    pub fn set_prefs(&mut self, p: Prefs) {
        self.interval_ms = p.interval_ms;
        self.theme_name = p.theme;
        self.fold_pool = p.fold_pool;
        self.set_hide_game(!p.show_game);
    }

    /// Posição da GPU exibida numa lista de `n` GPUs (a 1ª se a escolhida sumiu).
    pub fn gpu_index(&self, n: usize) -> usize {
        if self.gpu_sel < n { self.gpu_sel } else { 0 }
    }

    /// Quantas GPUs a última coleta trouxe.
    pub fn gpu_count(&self) -> usize {
        self.fast
            .as_ref()
            .and_then(|f| f.gpus.as_ref().ok())
            .map_or(0, Vec::len)
    }

    /// Tecla `g`: próxima GPU. Os extremos da sessão da GPU passam a ser os da nova (zerados);
    /// a lista da aba GPU espera a coleta seguinte, como na troca de aba.
    pub fn next_gpu(&mut self) {
        let n = self.gpu_count();
        if n < 2 {
            return;
        }
        self.select_gpu((self.gpu_index(n) + 1) % n);
    }

    /// Troca a GPU exibida (tecla `g`, ou a selecionada sumiu): extremos zerados, e a lista da
    /// aba GPU vem da última coleta lenta, que já trouxe todas as GPUs (ou a falha).
    fn select_gpu(&mut self, sel: usize) {
        self.gpu_sel = sel;
        self.reset_gpu_session();
        self.gpu_procs = None;
        if self.tab == Tab::Gpu {
            match self.slow.as_ref().map(|s| &s.gpus) {
                Some(Ok(list)) => {
                    self.gpu_procs = self.slow_gpu(list).and_then(|g| g.procs.clone());
                }
                Some(Err(e)) => self.gpu_procs = Some(Err(e.clone())),
                None => {}
            }
        }
        self.gpu_table.cursor = super::table::Cursor::default();
        self.runtimes.clear();
    }

    /// `index` da GPU exibida: a da posição escolhida na lista rápida (que dá o título).
    fn shown_gpu_index(&self) -> Option<u32> {
        let list = self.fast.as_ref()?.gpus.as_ref().ok()?;
        list.get(self.gpu_index(list.len())).map(|g| g.index)
    }

    /// A GPU exibida na lista lenta. As threads refazem a lista cada uma no seu tempo (GPU que
    /// apareceu ou sumiu), então a junção é sempre pelo `index`, a mesma regra de [`Self::slow_of`]:
    /// sem a GPU na lenta, `None` (aguarda) em vez dos dados de outra. Sem a lista rápida, pela
    /// posição na própria lenta.
    pub fn slow_gpu<'a>(&self, list: &'a [GpuSlow]) -> Option<&'a GpuSlow> {
        match self.shown_gpu_index() {
            Some(i) => list.iter().find(|g| g.index == i),
            None => list.get(self.gpu_index(list.len())),
        }
    }

    /// A coleta lenta (PCIe, VRAM por categoria, processos) de uma GPU da lista rápida.
    pub fn slow_of(&self, g: &Gpu) -> Option<&GpuSlow> {
        self.slow
            .as_ref()?
            .gpus
            .as_ref()
            .ok()?
            .iter()
            .find(|x| x.index == g.index)
    }

    /// Leituras da thread lenta (temperatura e SMART) dos discos que a coleta rápida mostra:
    /// um disco removido (USB) não aparece. Sem a lista rápida, todas. A única regra de junção
    /// entre as duas listas de discos.
    pub fn disk_readings(&self) -> impl Iterator<Item = DiskReading<'_>> {
        let fast = self.fast.as_ref().map(|f| f.disks.as_ref());
        let temps = match self.slow.as_ref().map(|s| &s.disk_temps) {
            Some(Ok(l)) => l.as_slice(),
            _ => &[],
        };
        temps.iter().filter_map(move |t| {
            let disk = match fast {
                Some(Ok(list)) => Some(list.iter().find(|d| d.number == t.number)?),
                _ => None,
            };
            Some(DiskReading {
                temp: t,
                disk,
                current: disk.is_none_or(|d| same_disk(t, d)),
            })
        })
    }

    /// A leitura da thread lenta do disco `d` (mesmo número; `current` diz se é do mesmo modelo).
    pub fn reading_of(&self, d: &Disk) -> Option<DiskReading<'_>> {
        self.disk_readings().find(|r| r.temp.number == d.number)
    }

    /// Extremos da sessão da GPU exibida (zerados ao trocar de GPU).
    fn reset_gpu_session(&mut self) {
        for m in [
            &mut self.session.gpu,
            &mut self.session.gpu_temp,
            &mut self.session.gpu_power,
            &mut self.session.vram,
            &mut self.session.gfx_clock,
        ] {
            *m = MinMax::default();
        }
    }

    /// Abas com coleta própria visíveis (o motor só coleta o que aparece).
    pub fn view(&self) -> View {
        View {
            procs: self.tab == Tab::Processes,
            gpu: self.tab == Tab::Gpu,
        }
    }

    /// Troca de aba: a lista da aba que sai é descartada (ao voltar, espera dado novo em vez
    /// de mostrar um retrato velho) e as áreas de clique de lista são limpas.
    pub fn set_tab(&mut self, t: Tab) {
        if t != self.tab {
            self.tab = t;
            self.procs = None;
            self.gpu_procs = None;
            self.hits.list = None;
            if matches!(self.modal, Modal::Filter) {
                self.modal = Modal::None;
            }
            // A última coleta lenta já trouxe a falha das abas (a thread parou): ela aparece
            // em vez de "waiting" (dado novo, se vier, substitui).
            // Só nas abas que mostram a lista: na Geral nada a limparia (a coleta para) e a
            // falha ficaria presa no rodapé.
            // A lista da GPU herda a falha da coleta da GPU (não a dos processos).
            if matches!(t, Tab::Processes | Tab::Gpu)
                && let Some(Some(Err(e))) = self.slow.as_ref().map(|s| &s.procs)
            {
                self.procs = Some(Err(e.clone()));
            }
            if t == Tab::Gpu
                && let Some(Err(e)) = self.slow.as_ref().map(|s| &s.gpus)
            {
                self.gpu_procs = Some(Err(e.clone()));
            }
        }
    }

    /// Nova coleta da thread lenta.
    pub fn push_slow(&mut self, s: impl Into<Arc<Slow>>) {
        let s = s.into();
        if let Some(p) = &s.procs
            && self.tab == Tab::Processes
        {
            self.procs = Some(p.clone());
        }
        if self.tab == Tab::Gpu {
            if let Some(p) = &s.procs {
                self.procs = Some(p.clone());
            }
            match &s.gpus {
                Ok(list) => {
                    if let Some(g) = self.slow_gpu(list) {
                        if let Some(p) = &g.procs {
                            self.gpu_procs = Some(p.clone());
                        }
                    } else {
                        // A GPU exibida não está na lista lenta (sumiu, ou a lenta ainda não a
                        // achou): a lista dela não vale mais.
                        self.gpu_procs = None;
                        self.runtimes.clear();
                    }
                }
                Err(e) => self.gpu_procs = Some(Err(e.clone())),
            }
            // Runtimes de processos que saíram da lista não valem mais.
            if let Some(Ok(list)) = &self.gpu_procs {
                self.runtimes
                    .retain(|pid, (name, _)| list.iter().any(|p| p.pid == *pid && &p.name == name));
            }
        }
        self.slow = Some(s);
        self.update_sensors();
    }

    /// PIDs que a leitura de módulos nunca abre: o jogo e os apps com o hook do RTSS.
    /// `None`: o RTSS ainda não deu a lista (início, RTSS fechado ou reconectando): sem ela não
    /// dá para saber qual processo é jogo, então nenhum é aberto.
    pub fn protected_pids(&self) -> Option<Vec<u32>> {
        let f = self.fps.as_ref()?;
        f.rtss.as_ref().ok()?;
        let mut v = f.hooked.clone();
        if let Ok(g) = &f.game {
            v.push(g.pid);
        }
        Some(v)
    }

    /// `true` quando a GPU atualmente selecionada expõe vídeo unificado (ex.: AMD VCN).
    pub(super) fn active_gpu_unified_video(&self) -> bool {
        let Some(Ok(list)) = self.fast.as_ref().map(|f| &f.gpus) else {
            return false;
        };
        list.get(self.gpu_index(list.len()))
            .is_some_and(|g| g.unified_video)
    }

    /// Enter na aba GPU: pedido de leitura dos runtimes do processo selecionado (aplicando
    /// antes as teclas de seleção ainda pendentes, sobre a lista exibida). A leitura em si roda
    /// fora da thread da interface (`RuntimeJob::run`); até lá, "reading modules".
    pub fn request_runtimes(&mut self) -> Option<RuntimeJob> {
        let Some(Ok(list)) = &self.gpu_procs else {
            return None;
        };
        let unified_video = self.active_gpu_unified_video();
        let rows = gpu_tab::sorted_gpu_with(
            list,
            self.gpu_table.sort,
            self.gpu_table.reverse,
            &self.filter,
            unified_video,
        );
        let pids: Vec<u32> = rows.iter().map(|p| p.pid).collect();
        let page = self.gpu_table.cursor.page();
        let (Some(i), _) = self.gpu_table.cursor.resolve(&pids, page) else {
            return None;
        };
        let (pid, name) = (rows[i].pid, rows[i].name.clone());
        // Uma leitura por processo de cada vez (Enter segurado repetiria a tecla ~30 vezes por
        // segundo, cada uma com uma thread).
        if self
            .runtimes
            .get(&pid)
            .is_some_and(|(n, r)| *n == name && matches!(r, RuntimeStatus::Reading))
        {
            return None;
        }
        let create = match &self.procs {
            Some(Ok(l)) => l.iter().find(|p| p.pid == pid).map(|p| p.create),
            _ => None,
        };
        let Some(protected) = self.protected_pids() else {
            self.runtimes.insert(
                pid,
                (
                    name,
                    RuntimeStatus::Ready(crate::model::neutral(
                        "skipped: waiting for RTSS to list the hooked apps (anticheat safety)",
                    )),
                ),
            );
            return None;
        };
        self.runtimes
            .insert(pid, (name.clone(), RuntimeStatus::Reading));
        Some(RuntimeJob {
            pid,
            name,
            create,
            protected,
        })
    }

    /// Resultado de uma leitura de runtimes (vale se o processo da linha ainda é o mesmo).
    pub fn finish_runtimes(&mut self, pid: u32, name: String, r: Metric<Vec<&'static str>>) {
        if self.runtimes.get(&pid).is_some_and(|(n, _)| *n == name) {
            self.runtimes.insert(pid, (name, RuntimeStatus::Ready(r)));
        }
    }

    /// Processo da linha selecionada na aba Processos (na ordem e com o filtro da tela).
    pub fn selected_proc(&self) -> Option<Proc> {
        let Some(Ok(list)) = &self.procs else {
            return None;
        };
        let rows = procs_tab::proc_rows(self, list);
        let pids: Vec<u32> = rows.iter().map(|(p, _)| p.pid).collect();
        self.proc_table
            .cursor
            .peek(&pids)
            .map(|i| rows[i].0.clone())
    }

    /// Zera os extremos da sessão (tecla `r`). O histórico do jogo também: só o `r` o zera
    /// (jogos trocam de executável e congelam ao carregar, e isso não deve apagar o gráfico).
    pub fn reset_session(&mut self) {
        self.session = Session::default();
        self.game_fps = Series::default();
        self.game_real = Series::default();
        self.game_ft = Series::default();
        self.pending_fps = None;
        self.pending_ft = None;
    }

    /// Nova coleta da thread rápida: guarda, alimenta os históricos (inclusive os do jogo, no
    /// mesmo ritmo) e os extremos da sessão.
    pub fn push_fast(&mut self, f: impl Into<Arc<Fast>>) {
        let f = f.into();
        let usage = |m: &Metric<f64>| m.as_ref().map_or(f64::NAN, |v| v / 100.0);
        if let Ok(c) = &f.cpu {
            self.cpu.push(usage(&c.usage));
            self.cpu_kernel.push(usage(&c.kernel));
            if let Ok(v) = &c.usage {
                self.session.cpu.update(*v);
            }
            if let Ok(per) = &c.per_logical {
                self.cores.resize_with(per.len(), Series::default);
                self.cores_kernel.resize_with(per.len(), Series::default);
                let kern = c.kernel_per_logical.as_ref().ok();
                for (i, (s, v)) in self.cores.iter_mut().zip(per).enumerate() {
                    s.push(v / 100.0);
                    let k = kern.and_then(|k| k.get(i)).copied().unwrap_or(0.0);
                    self.cores_kernel[i].push(k / 100.0);
                }
            }
        }
        if let Ok(s) = &f.cpu_sensors {
            if let Ok(t) = &s.tctl {
                self.session.tctl.update(*t);
            }
            if let Ok(w) = &s.package_power {
                self.session.cpu_power.update(*w);
            }
        }
        if let Ok(list) = &f.gpus {
            self.gpu.resize_with(list.len(), Series::default);
            for (s, g) in self.gpu.iter_mut().zip(list) {
                let (_, v) = busiest_engine(g);
                let any = [&g.usage, &g.encoder, &g.decoder].iter().any(|m| m.is_ok());
                s.push(if any { f64::from(v) / 100.0 } else { f64::NAN });
            }
            self.gpu_video.resize_with(list.len(), Default::default);
            for (s, g) in self.gpu_video.iter_mut().zip(list) {
                let other = g
                    .other_engine
                    .as_ref()
                    .map(|(_, v)| *v)
                    .map_err(Clone::clone);
                let other2 = g
                    .other_engine_2
                    .as_ref()
                    .map(|(_, v)| *v)
                    .map_err(Clone::clone);
                let all = [
                    &g.encoder,
                    &g.decoder,
                    &g.mem_activity,
                    &g.usage,
                    &other,
                    &other2,
                ];
                for (s, m) in s.iter_mut().zip(all) {
                    s.push(m.as_ref().map_or(f64::NAN, |v| f64::from(*v) / 100.0));
                }
            }
        }
        // A GPU selecionada sumiu (eGPU desconectada): volta para a primeira, com os extremos
        // zerados (senão os da antiga recebem os valores da nova).
        if let Ok(list) = &f.gpus
            && !list.is_empty()
            && self.gpu_sel >= list.len()
        {
            // `fast` ainda é a coleta anterior: a lista da aba vem da lenta, já pelo índice 0.
            self.select_gpu(0);
        }
        if let Ok(list) = &f.gpus
            && let Some(g) = list.get(self.gpu_index(list.len()))
        {
            let (_, v) = busiest_engine(g);
            if [&g.usage, &g.encoder, &g.decoder].iter().any(|m| m.is_ok()) {
                self.session.gpu.update(f64::from(v));
            }
            if let Ok(t) = &g.temp {
                self.session.gpu_temp.update(f64::from(*t));
            }
            if let Ok((p, _)) = &g.power {
                self.session.gpu_power.update(*p);
            }
            if let Ok((u, _)) = &g.dedicated {
                let used = if g.power_is_apu
                    && let Ok((su, _)) = &g.shared
                {
                    u.saturating_add(*su)
                } else {
                    *u
                };
                self.session.vram.update(used as f64);
            }
            if let Ok((c, _)) = &g.clock_graphics {
                self.session.gfx_clock.update(f64::from(*c));
            }
        }
        if let Ok(m) = &f.memory {
            if let Ok(u) = &m.used {
                self.session.ram.update(*u as f64);
            }
            if let Ok((c, _)) = &m.commit {
                self.session.commit.update(*c as f64);
            }
        }
        if let Ok(list) = &f.disks {
            self.disks
                .retain(|n, _| list.iter().any(|d| d.number == *n));
            for d in list {
                self.disks
                    .entry(d.number)
                    .or_default()
                    .push(usage(&d.active));
            }
        }
        if let Ok(list) = &f.nics {
            self.send.retain(|a, _| list.iter().any(|n| &n.alias == a));
            self.recv.retain(|a, _| list.iter().any(|n| &n.alias == a));
            for n in list {
                let v = |m: &Metric<f64>| m.as_ref().copied().unwrap_or(f64::NAN);
                self.send
                    .entry(n.alias.clone())
                    .or_default()
                    .push(v(&n.send));
                self.recv
                    .entry(n.alias.clone())
                    .or_default()
                    .push(v(&n.recv));
                if let Ok(s) = &n.send {
                    self.session
                        .send
                        .entry(n.alias.clone())
                        .or_default()
                        .update(*s);
                }
                if let Ok(r) = &n.recv {
                    self.session
                        .recv
                        .entry(n.alias.clone())
                        .or_default()
                        .update(*r);
                }
            }
        }
        // Jogo no ritmo da UI: 1 ponto por tick (FPS mais recente; pior frametime do tick),
        // enquanto houver jogo em foco, mesmo sem dado novo no tick (intervalo menor que o do
        // RTSS, ou jogo congelado: FPS atual, 0 sem frames no último segundo). As duas séries
        // andam juntas; frametime sem frame no tick é lacuna (NaN), nunca um 0 ms falso. No
        // ocioso (sem jogo em foco), quando já há histórico, empurra lacuna (NaN) para os
        // gráficos continuarem andando com o tempo e o trecho antigo sair pela esquerda.
        let (fps, ft) = (self.pending_fps.take(), self.pending_ft.take());
        let game = self.fps.as_ref().and_then(|f| f.game.as_ref().ok());
        if game.is_some() || fps.is_some() || ft.is_some() {
            let now = game.and_then(|g| g.fps.as_ref().ok().copied());
            self.game_fps.push(fps.or(now).unwrap_or(0.0));
            // Frames reais (frame gen): a parte de baixo do gráfico de FPS, mais escura.
            let real = game.and_then(|g| g.framegen).map(|fg| fg.real_fps);
            self.game_real.push(real.unwrap_or(f64::NAN));
            self.game_ft.push(ft.unwrap_or(f64::NAN));
        } else if !self.game_fps.0.is_empty() {
            self.game_fps.push(f64::NAN);
            self.game_real.push(f64::NAN);
            self.game_ft.push(f64::NAN);
            // Depois que toda a série antiga rolou para fora do histórico, limpa para o ocioso
            // voltar ao estado inicial sem rótulos de escala vazios.
            if !self.game_fps.has_finite() && !self.game_ft.has_finite() {
                self.game_fps.0.clear();
                self.game_real.0.clear();
                self.game_ft.0.clear();
            }
        }
        self.fast = Some(f);
        self.update_sensors();
    }

    /// Novo estado do RTSS (a cada 250 ms com jogo): o número de FPS atualiza na hora; os
    /// gráficos esperam o tick da UI.
    pub fn push_fps(&mut self, s: impl Into<Arc<Fps>>) {
        let s = s.into();
        if let Ok(g) = &s.game {
            if let Ok(v) = &g.fps {
                self.pending_fps = Some(*v);
                self.session.fps.update(*v);
            }
            // Extremos do frametime: o melhor e o pior frame vistos (coerentes com o atual).
            if let Ok((_, lo, hi)) = &g.frametime {
                self.session.ft.update(*lo);
                self.session.ft.update(*hi);
            }
            if let Some(p) = g.peak_ms {
                self.pending_ft = Some(self.pending_ft.map_or(p, |q| q.max(p)));
            }
        }
        self.fps = Some(s);
    }

    /// Mínimo e máximo da sessão de cada sensor, pelo mesmo percurso da aba Sensores
    /// (`sensors_tab::walk`): só a identidade e o valor, sem montar as linhas de texto.
    fn update_sensors(&mut self) {
        let mut map = std::mem::take(&mut self.session.sensors);
        super::sensors_tab::walk(self, &mut |r| {
            if let (Some(id), Some(v)) = (r.id, r.now) {
                map.entry(id).or_default().update(v);
            }
        });
        self.session.sensors = map;
    }
}

/// Leitura de runtimes pedida pela interface, feita numa thread à parte (abrir um processo
/// travado não congela a tela).
#[derive(Debug, PartialEq, Eq)]
pub struct RuntimeJob {
    pub pid: u32,
    pub name: String,
    pub create: Option<u64>,
    pub protected: Vec<u32>,
}

impl RuntimeJob {
    pub fn run(&self) -> Metric<Vec<&'static str>> {
        crate::collect::modules::runtimes(self.pid, &self.name, self.create, &self.protected)
    }
}

/// Caixas da aba Geral que a tecla `z` amplia, na ordem em que ela as percorre.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Zoom {
    Cpu,
    Gpu,
    Net,
    Disks,
    Game,
}

impl Zoom {
    const ALL: [Self; 5] = [Self::Cpu, Self::Gpu, Self::Net, Self::Disks, Self::Game];

    /// Próxima caixa; depois da última, a aba volta ao normal. Com `hide_game`, pula `Game`.
    pub fn next(z: Option<Self>, hide_game: bool) -> Option<Self> {
        let mut cur = match z {
            None => Some(Self::ALL[0]),
            Some(z) => {
                let i = Self::ALL.iter().position(|x| *x == z).unwrap_or(0);
                Self::ALL.get(i + 1).copied()
            }
        };
        if hide_game && cur == Some(Self::Game) {
            cur = None;
        }
        cur
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Cpu => "cpu + memory",
            Self::Gpu => "gpu",
            Self::Net => "net",
            Self::Disks => "disks",
            Self::Game => "game",
        }
    }
}

/// Onde cada coisa clicável ficou no último desenho (o mouse só acelera o que o teclado faz).
#[derive(Default)]
pub struct Hits {
    /// Abas na barra do topo: (coluna inicial, coluna final exclusiva, aba).
    pub tabs: Vec<(u16, u16, Tab)>,
    /// Lista da aba Processos ou GPU.
    pub list: Option<ListHit>,
}

pub struct ListHit {
    /// Linha do cabeçalho e as colunas visíveis: (início, fim exclusivo, índice da coluna).
    pub header_y: u16,
    pub cols: Vec<(u16, u16, usize)>,
    /// Linhas de dados visíveis e a primeira linha da lista que aparece nelas.
    pub body: Rect,
    pub offset: usize,
    pub len: usize,
}

/// Tempo em que a mensagem de uma ação fica na tela.
pub const TOAST_FOR: std::time::Duration = std::time::Duration::from_secs(6);

/// Estado da atualização na tela.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UpdateUi {
    /// Versão nova encontrada: pergunta.
    Offer(String),
    /// Baixando, conferindo e trocando.
    Applying(String),
}
