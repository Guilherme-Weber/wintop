//! Frames do jogo por ETW (a lógica do PresentMon, enxuta), numa sessão em tempo real própria:
//!
//! - DXGI `Present_Start` (Microsoft-Windows-DXGI, evento 42): todo frame apresentado pelo jogo,
//!   inclusive os gerados pelo frame gen (o Streamline apresenta cada um). Frametime = intervalo
//!   entre `Present_Start` da mesma swap chain.
//! - `PCLStatsTraceLoggingProvider` (Reflex/PC Latency, TraceLogging, registrado pelo jogo):
//!   `PCLStatsEvent` com `Marker` = 0 (`SIMULATION_START`) uma vez por frame **real**;
//!   `PCLStatsEventV3` com `Marker` = 22 (`NUM_PRESENTS_IN_BATCH`) e `Value` = frames
//!   apresentados por frame real (o multiplicador do frame gen).
//!
//! The providers are enabled with a PID filter (the game only) and, for DXGI and
//! `Intel-PresentMon`, an event-ID filter (only the events read here; PID-only if Windows
//! rejects it). The consumer thread batches the events and hands them to the collector once per
//! delivered buffer. Os eventos são lidos sem o TDH:
//! o payload do DXGI pelo layout do manifesto e os do TraceLogging pelos metadados que vêm no
//! próprio evento (`EVENT_HEADER_EXT_TYPE_EVENT_SCHEMA_TL`). Ligar o PCL faz o jogo emitir
//! também o "ping" de latência (mensagem ou tecla F13-F15 para a própria janela, a cada
//! 100-300 ms), como com o overlay da NVIDIA ou o FrameView.

use std::cell::RefCell;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;

use windows::Win32::Foundation::{ERROR_SUCCESS, FILETIME, WIN32_ERROR};
use windows::Win32::System::Diagnostics::Etw::{
    CONTROLTRACE_HANDLE, CloseTrace, ControlTraceW, ENABLE_TRACE_PARAMETERS,
    ENABLE_TRACE_PARAMETERS_VERSION_2, EVENT_CONTROL_CODE_DISABLE_PROVIDER,
    EVENT_CONTROL_CODE_ENABLE_PROVIDER, EVENT_FILTER_DESCRIPTOR, EVENT_FILTER_TYPE_EVENT_ID,
    EVENT_FILTER_TYPE_PID, EVENT_HEADER_EXT_TYPE_EVENT_SCHEMA_TL, EVENT_HEADER_FLAG_32_BIT_HEADER,
    EVENT_RECORD, EVENT_TRACE_CONTROL_STOP, EVENT_TRACE_LOGFILEW, EVENT_TRACE_PROPERTIES,
    EVENT_TRACE_REAL_TIME_MODE, EnableTraceEx2, OpenTraceW, PROCESS_TRACE_MODE_EVENT_RECORD,
    PROCESS_TRACE_MODE_RAW_TIMESTAMP, PROCESS_TRACE_MODE_REAL_TIME, ProcessTrace, StartTraceW,
    TRACE_LEVEL_INFORMATION, TRACE_LEVEL_VERBOSE, WNODE_FLAG_TRACED_GUID,
};
use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
use windows::core::{GUID, PCWSTR, PWSTR};

use crate::win::wide;

/// Microsoft-Windows-DXGI.
pub const DXGI: GUID = GUID::from_u128(0xCA11C036_0102_4A2D_A6AD_F03CFED5D3C9);
/// DXGI `Present_Start` (evento 42) e `Present_Stop` (evento 43).
const DXGI_PRESENT_START: u16 = 42;
const DXGI_PRESENT_STOP: u16 = 43;
/// `DXGI_PRESENT_TEST`: só testa a oclusão, sem apresentar.
const DXGI_PRESENT_TEST: u32 = 0x1;
/// `PCLStatsTraceLoggingProvider` (`pclstats.h` do Streamline da NVIDIA).
pub const PCL: GUID = GUID::from_u128(0x0d216f06_82a6_4d49_bc4f_8f38ae56efab);
/// `Intel-PresentMon` (provider ETW cross-vendor: AMD FSR-FG, AMD AFMF, Intel XeSS-FG, DLSS).
pub const INTEL_PRESENTMON: GUID = GUID::from_u128(0xECAA4712_4644_442F_B94C_A32F6CF8A499);
/// `PCLSTATS_SIMULATION_START`: um por frame real.
const MARKER_SIM_START: u64 = 0;
/// `PCLSTATS_PRESENT_START`: the game enters its own `Present` call for a real frame.
const MARKER_PRESENT_START: u64 = 4;
/// `PCLSTATS_PRESENT_END`: fim da submissão do Present do frame (pareado por `FrameID`).
const MARKER_PRESENT_END: u64 = 5;
/// `PCLSTATS_NUM_PRESENTS_IN_BATCH`: `Value` = frames apresentados por frame real.
const MARKER_PRESENTS_IN_BATCH: u64 = 22;
/// Event IDs do `Intel-PresentMon` (`PresentData/ETW/Intel_PresentMon.h`, `#pragma pack(push, 1)`).
const PM_PRESENT_FRAME_TYPE: u16 = 1;
const PM_FLIP_FRAME_TYPE: u16 = 2;
const PM_APP_SIM_START: u16 = 0x0034;
/// Valores de `Intel_PresentMon::FrameType`.
const PM_FT_ORIGINAL: u8 = 1;
const PM_FT_INTEL_XEFG: u8 = 50;
const PM_FT_AMD_AFMF: u8 = 100;
const PM_FT_AMD_FSR_FG: u8 = 101;
const PM_FT_NVIDIA_DLSS: u8 = 150;
/// `FlushTimer` em milissegundos (evntrace.h, Windows 8+): sem isso o mínimo é 1 s, e os frames
/// chegariam em blocos de até 1 s.
const EVENT_TRACE_USE_MS_FLUSH_TIMER: u32 = 0x10;
/// Entrega dos buffers a cada 100 ms.
const FLUSH_MS: u32 = 100;
/// Eventos guardados entre duas leituras do coletor (250 ms; 64 mil = 256 mil eventos/s):
/// acima disso os novos são descartados (contados), sem crescer a memória.
const MAX_INBOX: usize = 65_536;

/// O que um evento do jogo diz.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// Frame apresentado (real ou gerado), na swap chain dada (`DXGI Present_Start`).
    Present { swapchain: u64 },
    /// Fim da chamada `IDXGISwapChain::Present` (`DXGI Present_Stop`, pareado por `tid`).
    PresentStop { ok: bool },
    /// Início da simulação de um frame real (Reflex `PCLStatsEvent`, marker 0).
    SimStart { frame_id: Option<u64> },
    /// Start of the game's own `Present` call for a real frame (Reflex `PCLStatsEvent`, marker 4).
    AppPresentStart { frame_id: u64 },
    /// Fim do Present de um frame real (Reflex `PCLStatsEvent`, marker 5).
    PresentEnd { frame_id: u64 },
    /// Frames apresentados por frame real (Reflex `PCLStatsEventV3`; frame gen ativo quando > 1).
    Multiplier(u32),
    /// Início da simulação de um frame real pelo `Intel-PresentMon` (`AppSimulationStart_Info`).
    PmSimStart,
    /// Frame classificado explicitamente pelo `Intel-PresentMon` (`PresentFrameType`/`FlipFrameType`):
    /// `generated = true` para XeSS-FG, AMD AFMF, AMD FSR-FG ou NVIDIA DLSS; `false` para Original.
    PmFrame { generated: bool },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Event {
    pub pid: u32,
    /// Thread that emitted the event (`EventHeader.ThreadId`), used to pair DXGI `Present_Start`/`Present_Stop`.
    pub tid: u32,
    /// Carimbo de tempo do evento (QPC: `ClientContext` = 1).
    pub qpc: i64,
    pub kind: Kind,
}

#[derive(Default)]
struct Inbox {
    events: Vec<Event>,
    dropped: u64,
}

/// Estado dividido entre o callback do ETW (thread do consumidor) e o coletor.
#[derive(Default)]
struct Shared {
    /// PID acompanhado (0 = nenhum): eventos de outros processos são descartados no callback,
    /// além do filtro de PID do próprio ETW.
    target: AtomicU32,
    inbox: Mutex<Inbox>,
    /// QPC ticks after which the consumer hands its batch over even if no buffer callback came.
    flush_ticks: i64,
}

impl Shared {
    /// Moves the consumer's batch into the inbox under one lock; past `MAX_INBOX` the rest is
    /// counted as dropped. `batch` keeps its capacity.
    fn hand_over(&self, batch: &mut Vec<Event>) {
        if batch.is_empty() {
            return;
        }
        let mut inbox = self.inbox.lock().unwrap_or_else(PoisonError::into_inner);
        let take = MAX_INBOX
            .saturating_sub(inbox.events.len())
            .min(batch.len());
        inbox.dropped += (batch.len() - take) as u64;
        inbox.events.extend_from_slice(&batch[..take]);
        batch.clear();
    }
}

/// Events classified on the consumer thread and not handed over yet (`QPC` of the first one).
/// Only the `etw` consumer thread touches it: `event` fills it, `flush` (after every
/// delivered buffer, ~10 per second), a full batch, an old batch or the end of `ProcessTrace`
/// empty it.
struct Batch {
    events: Vec<Event>,
    first_qpc: i64,
}

thread_local! {
    static BATCH: RefCell<Batch> = const {
        RefCell::new(Batch {
            events: Vec::new(),
            first_qpc: 0,
        })
    };
}

/// Batch size handed over at once even before the buffer callback (bounds the batch memory).
const MAX_BATCH: usize = 1024;

// --- Leitura dos eventos (sem TDH) ---

/// Tamanho fixo de um tipo de entrada do TraceLogging (`TlgIn*` = `TDH_INTYPE`), ou `None` para
/// os de tamanho variável (strings, binário, SID, struct), que encerram a leitura dos campos.
fn tl_size(in_type: u8, ptr64: bool) -> Option<usize> {
    Some(match in_type {
        3 | 4 => 1,                 // INT8, UINT8
        5 | 6 => 2,                 // INT16, UINT16
        7 | 8 | 11 | 13 | 20 => 4,  // INT32, UINT32, FLOAT, BOOL32, HEXINT32
        9 | 10 | 12 | 17 | 21 => 8, // INT64, UINT64, DOUBLE, FILETIME, HEXINT64
        15 | 18 => 16,              // GUID, SYSTEMTIME
        16 => {
            if ptr64 {
                8
            } else {
                4
            }
        }
        _ => return None,
    })
}

/// Lê um byte e os de continuação (bit 0x80) que o seguem; devolve o primeiro.
fn chained(m: &[u8], pos: &mut usize, max: usize) -> Option<u8> {
    let first = *m.get(*pos)?;
    *pos += 1;
    let mut b = first;
    let mut n = 1;
    while b & 0x80 != 0 {
        if n >= max {
            return None;
        }
        b = *m.get(*pos)?;
        *pos += 1;
        n += 1;
    }
    Some(first)
}

fn cstr<'a>(m: &'a [u8], pos: &mut usize) -> Option<&'a [u8]> {
    let rest = m.get(*pos..)?;
    let end = rest.iter().position(|&b| b == 0)?;
    *pos += end + 1;
    Some(&rest[..end])
}

/// Campo de tamanho fixo de um evento TraceLogging: (nome, deslocamento no payload, tamanho).
type Field<'a> = (&'a [u8], usize, usize);

/// Top-level fields read per TraceLogging event; later ones are not read (the PCL markers use
/// the first three).
const MAX_TL_FIELDS: usize = 16;

/// The fixed-size fields of a TraceLogging event, on the stack (one per frame marker: no heap).
struct TlFields<'a> {
    list: [Field<'a>; MAX_TL_FIELDS],
    len: usize,
}

impl<'a> TlFields<'a> {
    fn as_slice(&self) -> &[Field<'a>] {
        &self.list[..self.len]
    }
}

/// Evento TraceLogging: nome e os campos de topo de tamanho fixo `(nome, deslocamento, tamanho)`
/// no payload, até o primeiro de tamanho variável (ou array), at most `MAX_TL_FIELDS`.
///
/// Metadados: `UINT16 TotalSize; UINT8 Extension[] (continua com 0x80); char Name[];` e, por
/// campo, `char Name[]; UINT8 InType (0x80: segue OutType); [UINT8 OutType (0x80: segue a tag,
/// 1-4 bytes)]`. `InType & 0x60` = array.
fn tl_fields(meta: &[u8], ptr64: bool) -> Option<(&[u8], TlFields<'_>)> {
    let total = usize::from(u16::from_le_bytes(meta.get(..2)?.try_into().ok()?));
    let meta = meta.get(..total.min(meta.len()))?;
    let mut pos = 2;
    chained(meta, &mut pos, 8)?;
    let name = cstr(meta, &mut pos)?;
    let mut fields = TlFields {
        list: [(&[][..], 0, 0); MAX_TL_FIELDS],
        len: 0,
    };
    let mut off = 0usize;
    while pos < meta.len() && fields.len < MAX_TL_FIELDS {
        let fname = cstr(meta, &mut pos)?;
        let in_type = *meta.get(pos)?;
        pos += 1;
        if in_type & 0x80 != 0 {
            let out = *meta.get(pos)?;
            pos += 1;
            if out & 0x80 != 0 {
                chained(meta, &mut pos, 4)?;
            }
        }
        if in_type & 0x60 != 0 {
            break;
        }
        let Some(size) = tl_size(in_type & 0x1F, ptr64) else {
            break;
        };
        fields.list[fields.len] = (fname, off, size);
        fields.len += 1;
        off = off.checked_add(size)?;
    }
    Some((name, fields))
}

/// Inteiro (até 8 bytes, little-endian, sem sinal) do campo `name`.
fn tl_int(fields: &[Field<'_>], data: &[u8], name: &[u8]) -> Option<u64> {
    let &(_, off, size) = fields.iter().find(|f| f.0 == name)?;
    if size > 8 {
        return None;
    }
    let raw = data.get(off..off.checked_add(size)?)?;
    let mut b = [0u8; 8];
    b[..size].copy_from_slice(raw);
    Some(u64::from_le_bytes(b))
}

/// Classifica um evento já filtrado pelo PID: DXGI `Present_Start` pelo layout do manifesto
/// (primeiro campo = ponteiro da swap chain), PCL pelos metadados do TraceLogging.
fn classify(provider: &GUID, id: u16, ptr64: bool, data: &[u8], tl: Option<&[u8]>) -> Option<Kind> {
    if *provider == DXGI {
        if id == DXGI_PRESENT_STOP {
            let hr = i32::from_le_bytes(data.get(..4)?.try_into().ok()?);
            return Some(Kind::PresentStop { ok: hr >= 0 });
        }
        if id != DXGI_PRESENT_START {
            return None;
        }
        let (swapchain, rest) = if ptr64 {
            (u64::from_le_bytes(data.get(..8)?.try_into().ok()?), 8)
        } else {
            (
                u64::from(u32::from_le_bytes(data.get(..4)?.try_into().ok()?)),
                4,
            )
        };
        // `Flags` depois do ponteiro: `DXGI_PRESENT_TEST` (0x1) não apresenta nada (teste de
        // oclusão), como no PresentMon.
        let flags = u32::from_le_bytes(data.get(rest..rest + 4)?.try_into().ok()?);
        if flags & DXGI_PRESENT_TEST != 0 {
            return None;
        }
        return Some(Kind::Present { swapchain });
    }
    if *provider == INTEL_PRESENTMON {
        let frame_type = match id {
            // PresentFrameType_Info: FrameId (u32) + FrameType (u8) [+ AppFrameId (u32)]
            PM_PRESENT_FRAME_TYPE => data.get(4).copied(),
            // FlipFrameType_Info: VidPn (u32) + Layer (u32) + PresentId (u64) + FrameType (u8)
            PM_FLIP_FRAME_TYPE => data.get(16).copied(),
            PM_APP_SIM_START if data.len() >= 4 => return Some(Kind::PmSimStart),
            _ => None,
        };
        return match frame_type {
            Some(PM_FT_ORIGINAL) => Some(Kind::PmFrame { generated: false }),
            Some(PM_FT_INTEL_XEFG | PM_FT_AMD_AFMF | PM_FT_AMD_FSR_FG | PM_FT_NVIDIA_DLSS) => {
                Some(Kind::PmFrame { generated: true })
            }
            _ => None,
        };
    }
    if *provider != PCL {
        return None;
    }
    let (name, fields) = tl_fields(tl?, ptr64)?;
    let fields = fields.as_slice();
    let marker = tl_int(fields, data, b"Marker")?;
    let frame_id = tl_int(fields, data, b"FrameID").filter(|&id| id > 0);
    match (name, marker) {
        (b"PCLStatsEvent" | b"PCLStatsEventV2", MARKER_SIM_START) => {
            Some(Kind::SimStart { frame_id })
        }
        (b"PCLStatsEvent" | b"PCLStatsEventV2", MARKER_PRESENT_START) => {
            frame_id.map(|frame_id| Kind::AppPresentStart { frame_id })
        }
        (b"PCLStatsEvent" | b"PCLStatsEventV2", MARKER_PRESENT_END) => {
            frame_id.map(|frame_id| Kind::PresentEnd { frame_id })
        }
        (b"PCLStatsEventV3", MARKER_PRESENTS_IN_BATCH) => {
            // `Value` é Int32 (lido sem sinal): negativo vira >= 2^31 e, como o absurdo, não
            // passa do filtro; campo maior que 32 bits é recusado.
            let v = u32::try_from(tl_int(fields, data, b"Value")?).ok()?;
            (1..=16).contains(&v).then_some(Kind::Multiplier(v))
        }
        _ => None,
    }
}

impl Consumer for Shared {
    fn event(&self, r: Record<'_>) {
        let target = self.target.load(Ordering::Relaxed);
        if target == 0 || r.pid() != target {
            return;
        }
        let Some(kind) = classify(
            r.provider(),
            r.id(),
            r.ptr64(),
            r.payload(),
            r.tl_metadata(),
        ) else {
            return;
        };
        let ev = Event {
            pid: r.pid(),
            tid: r.0.EventHeader.ThreadId,
            qpc: r.0.EventHeader.TimeStamp,
            kind,
        };
        BATCH.with_borrow_mut(|b| {
            if b.events.is_empty() {
                b.first_qpc = ev.qpc;
            }
            b.events.push(ev);
            // Normally `flush` hands the batch over; these bound its size and age if it does
            // not come.
            if b.events.len() >= MAX_BATCH || ev.qpc.saturating_sub(b.first_qpc) >= self.flush_ticks
            {
                self.hand_over(&mut b.events);
            }
        });
    }

    /// One lock per delivered buffer instead of one per event.
    fn flush(&self) {
        BATCH.with_borrow_mut(|b| self.hand_over(&mut b.events));
    }
}

// --- Callbacks ---

/// What reads the events of a session (`consume`), on the consumer thread.
pub(super) trait Consumer: Send + Sync + 'static {
    fn event(&self, r: Record<'_>);
    /// After the events of each delivered buffer, and once more when the session ended.
    fn flush(&self);
}

/// An event during its callback. Only `on_event` builds one, from the record ETW passes: that is
/// what makes the pointers inside it valid for `'a`.
#[derive(Clone, Copy)]
pub(super) struct Record<'a>(&'a EVENT_RECORD);

impl<'a> Record<'a> {
    pub(super) fn provider(self) -> &'a GUID {
        &self.0.EventHeader.ProviderId
    }

    pub(super) fn id(self) -> u16 {
        self.0.EventHeader.EventDescriptor.Id
    }

    /// Process that emitted the event.
    fn pid(self) -> u32 {
        self.0.EventHeader.ProcessId
    }

    /// Pointers in the payload have 64 bits.
    fn ptr64(self) -> bool {
        u32::from(self.0.EventHeader.Flags) & EVENT_HEADER_FLAG_32_BIT_HEADER == 0
    }

    pub(super) fn payload(self) -> &'a [u8] {
        let r = self.0;
        if r.UserData.is_null() || r.UserDataLength == 0 {
            return &[];
        }
        // SAFETY: payload of the event with the given size, valid during the callback (`'a`).
        unsafe {
            std::slice::from_raw_parts(r.UserData.cast::<u8>(), usize::from(r.UserDataLength))
        }
    }

    /// TraceLogging metadata, when the event carries it.
    fn tl_metadata(self) -> Option<&'a [u8]> {
        let r = self.0;
        if r.ExtendedData.is_null() {
            return None;
        }
        for i in 0..usize::from(r.ExtendedDataCount.min(64)) {
            // SAFETY: `ExtendedDataCount` valid items during the callback.
            let e = unsafe { &*r.ExtendedData.add(i) };
            if u32::from(e.ExtType) == EVENT_HEADER_EXT_TYPE_EVENT_SCHEMA_TL
                && e.DataPtr != 0
                && e.DataSize > 0
            {
                // SAFETY: extended data item with the given size, valid during the callback.
                return Some(unsafe {
                    std::slice::from_raw_parts(e.DataPtr as *const u8, usize::from(e.DataSize))
                });
            }
        }
        None
    }
}

/// # Safety
/// Only for `EventRecordCallback` of a log whose `Context` is null or points to a live `T`.
unsafe extern "system" fn on_event<T: Consumer>(r: *mut EVENT_RECORD) {
    if r.is_null() {
        return;
    }
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        // SAFETY: ETW passes a valid record during the callback.
        let r = unsafe { &*r };
        // SAFETY: `UserContext` = the `Context` of the log (see `# Safety`).
        if let Some(ctx) = unsafe { r.UserContext.cast::<T>().as_ref() } {
            ctx.event(Record(r));
        }
    }));
}

/// Returns TRUE to keep processing.
///
/// # Safety
/// Only for `BufferCallback` of a log whose `Context` is null or points to a live `T`.
unsafe extern "system" fn on_buffer<T: Consumer>(log: *mut EVENT_TRACE_LOGFILEW) -> u32 {
    if log.is_null() {
        return 1;
    }
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        // SAFETY: ETW passes the consumer's own `EVENT_TRACE_LOGFILEW`, valid during the call;
        // its `Context` as in `# Safety`.
        if let Some(ctx) = unsafe { (*log).Context.cast::<T>().as_ref() } {
            ctx.flush();
        }
    }));
    1
}

// --- Sessão ---

/// Event IDs per event-ID filter (the most any provider here asks for).
const MAX_FILTER_IDS: usize = 8;

/// `EVENT_FILTER_EVENT_ID` with `FilterIn` = TRUE for up to `MAX_FILTER_IDS` IDs, as
/// little-endian 16-bit words (`FilterIn` u8 + `Reserved` u8, `Count` u16, `Events[Count]` u16:
/// offsets 0, 1, 2 and 4, 2-byte alignment), and its size `FIELD_OFFSET(Events[Count])`.
fn event_id_filter(ids: &[u16]) -> ([u16; 2 + MAX_FILTER_IDS], u32) {
    let n = ids.len().min(MAX_FILTER_IDS);
    let mut f = [0u16; 2 + MAX_FILTER_IDS];
    f[0] = 1; // FilterIn = TRUE, Reserved = 0
    f[1] = n as u16;
    f[2..2 + n].copy_from_slice(&ids[..n]);
    (f, (4 + 2 * n) as u32)
}

/// A session that another program stopped.
pub(super) const STOPPED: &str = "the ETW session was stopped";

/// Buffer de `EVENT_TRACE_PROPERTIES` com espaço para o nome da sessão.
fn props_buf(name: &[u16]) -> Vec<u64> {
    let size = size_of::<EVENT_TRACE_PROPERTIES>() + name.len() * 2 + 64;
    let mut buf = vec![0u64; size.div_ceil(8)];
    let p = buf.as_mut_ptr().cast::<EVENT_TRACE_PROPERTIES>();
    // SAFETY: buffer alinhado e maior que a estrutura.
    unsafe {
        (*p).Wnode.BufferSize = (buf.len() * 8) as u32;
        (*p).LoggerNameOffset = size_of::<EVENT_TRACE_PROPERTIES>() as u32;
    }
    buf
}

/// Stops the session `name`. Always by name, never by handle: when another program stops one of
/// our sessions, Windows gives its number to the next session started, and the old handle would
/// stop that one.
pub(super) fn stop_by_name(name: &str) -> WIN32_ERROR {
    let name = wide(name);
    let mut buf = props_buf(&name);
    // SAFETY: propriedades num buffer próprio; nome terminado em zero.
    unsafe {
        ControlTraceW(
            CONTROLTRACE_HANDLE::default(),
            PCWSTR(name.as_ptr()),
            buf.as_mut_ptr().cast(),
            EVENT_TRACE_CONTROL_STOP,
        )
    }
}

/// Starts the real-time session `name` (QPC timestamps, a non-empty buffer delivered at most
/// `flush_ms` later), after stopping one left behind by an interrupted run.
pub(super) fn start_trace(
    name: &str,
    flush_ms: u32,
    buffer_kb: u32,
    max_buffers: u32,
) -> Result<CONTROLTRACE_HANDLE, String> {
    let _ = stop_by_name(name);
    let name = wide(name);
    let mut buf = props_buf(&name);
    let p = buf.as_mut_ptr().cast::<EVENT_TRACE_PROPERTIES>();
    // SAFETY: estrutura dentro do buffer próprio.
    unsafe {
        (*p).Wnode.Flags = WNODE_FLAG_TRACED_GUID;
        (*p).Wnode.ClientContext = 1; // carimbos em QPC
        (*p).LogFileMode = EVENT_TRACE_REAL_TIME_MODE | EVENT_TRACE_USE_MS_FLUSH_TIMER;
        (*p).FlushTimer = flush_ms;
        (*p).BufferSize = buffer_kb;
        (*p).MinimumBuffers = 4;
        (*p).MaximumBuffers = max_buffers;
    }
    let mut handle = CONTROLTRACE_HANDLE::default();
    // SAFETY: propriedades com espaço para o nome; nome terminado em zero.
    let e = unsafe { StartTraceW(&raw mut handle, PCWSTR(name.as_ptr()), p) };
    if e != ERROR_SUCCESS {
        return Err(format!(
            "StartTrace: {}",
            windows::core::Error::from_hresult(e.to_hresult()).message()
        ));
    }
    Ok(handle)
}

/// Starts the thread that hands the events of the session `name` to `ctx`, kept alive by the
/// thread until `ProcessTrace` returns (the session stopped).
pub(super) fn consume<T: Consumer>(
    thread: &str,
    name: &str,
    ctx: &Arc<T>,
) -> Result<JoinHandle<()>, String> {
    let ctx = Arc::clone(ctx);
    let mut name = wide(name);
    let (tx, rx) = std::sync::mpsc::channel();
    let consumer = std::thread::Builder::new()
        .name(thread.into())
        .spawn(move || {
            let mut log = EVENT_TRACE_LOGFILEW {
                LoggerName: PWSTR(name.as_mut_ptr()),
                Context: Arc::as_ptr(&ctx).cast_mut().cast(),
                ..Default::default()
            };
            log.Anonymous1.ProcessTraceMode = PROCESS_TRACE_MODE_REAL_TIME
                | PROCESS_TRACE_MODE_EVENT_RECORD
                // Carimbos em QPC cru (sem isso o ETW converte para FILETIME).
                | PROCESS_TRACE_MODE_RAW_TIMESTAMP;
            log.Anonymous2.EventRecordCallback = Some(on_event::<T>);
            log.BufferCallback = Some(on_buffer::<T>);
            // SAFETY: estrutura local preenchida; nome e contexto (um `T`, o tipo dos callbacks)
            // vivos até o fim da thread.
            let h = unsafe { OpenTraceW(&raw mut log) };
            let ok = h.Value != u64::MAX;
            let _ = tx.send(ok);
            if ok {
                // SAFETY: handle aberto acima; volta quando a sessão para.
                let _ =
                    unsafe { ProcessTrace(&[h], None::<*const FILETIME>, None::<*const FILETIME>) };
                // SAFETY: handle aberto acima.
                let _ = unsafe { CloseTrace(h) };
            }
            // Whatever the last buffer left behind (the session stopped).
            ctx.flush();
        })
        .map_err(|e| format!("ETW consumer thread: {e}"))?;
    if rx.recv().unwrap_or(false) {
        Ok(consumer)
    } else {
        let _ = consumer.join();
        Err("OpenTrace failed".into())
    }
}

/// Enables `guid` in the session: only for `pid` when given and, with a non-empty `ids`, only
/// those event IDs (ETW drops the others before they are written).
pub(super) fn enable_provider(
    handle: CONTROLTRACE_HANDLE,
    guid: &GUID,
    pid: Option<u32>,
    level: u8,
    ids: &[u16],
) -> WIN32_ERROR {
    let pids = [pid.unwrap_or(0)];
    let (id_filter, id_size) = event_id_filter(ids);
    let mut filters = [EVENT_FILTER_DESCRIPTOR::default(); 2];
    let mut n = 0;
    if pid.is_some() {
        filters[n] = EVENT_FILTER_DESCRIPTOR {
            Ptr: pids.as_ptr() as u64,
            Size: 4,
            Type: EVENT_FILTER_TYPE_PID,
        };
        n += 1;
    }
    if !ids.is_empty() {
        filters[n] = EVENT_FILTER_DESCRIPTOR {
            Ptr: id_filter.as_ptr() as u64,
            Size: id_size,
            Type: EVENT_FILTER_TYPE_EVENT_ID,
        };
        n += 1;
    }
    let params = ENABLE_TRACE_PARAMETERS {
        Version: ENABLE_TRACE_PARAMETERS_VERSION_2,
        EnableFilterDesc: filters.as_mut_ptr(),
        FilterDescCount: n as u32,
        ..Default::default()
    };
    // SAFETY: sessão aberta; `params`, `filters` e os dados apontados (`pids`, `id_filter`)
    // vivos na pilha durante a chamada (o ETW copia os filtros).
    unsafe {
        EnableTraceEx2(
            handle,
            guid,
            EVENT_CONTROL_CODE_ENABLE_PROVIDER.0,
            level,
            0,
            0,
            0,
            (n > 0).then_some(&raw const params),
        )
    }
}

fn disable_provider(handle: CONTROLTRACE_HANDLE, guid: &GUID) -> WIN32_ERROR {
    // SAFETY: open session; no filters.
    unsafe {
        EnableTraceEx2(
            handle,
            guid,
            EVENT_CONTROL_CODE_DISABLE_PROVIDER.0,
            0,
            0,
            0,
            0,
            None,
        )
    }
}

pub fn qpc_now() -> i64 {
    let mut q = 0i64;
    // SAFETY: saída local.
    let _ = unsafe { QueryPerformanceCounter(&raw mut q) };
    q
}

/// Sessão ETW em tempo real do wintop. Parada (e consumidor encerrado) no `Drop`.
pub struct Session {
    /// Only for the providers, and only while `alive` (see `stop_by_name`).
    handle: CONTROLTRACE_HANDLE,
    name: String,
    shared: Arc<Shared>,
    consumer: Option<JoinHandle<()>>,
    /// PID com os providers ligados agora.
    target: Option<u32>,
    freq: i64,
}

impl Session {
    /// Inicia a sessão `wintop-fps-s<sessão do Windows>` (uma instância do wintop por sessão:
    /// uma sessão ETW que sobrou de uma execução interrompida é parada antes).
    pub fn start() -> Result<Self, String> {
        let sid = crate::win::session_id().map_err(|e| format!("session id: {}", e.message()))?;
        Self::start_named(&format!("wintop-fps-s{sid}"))
    }

    fn start_named(name: &str) -> Result<Self, String> {
        // Poucos eventos (um ou dois por frame do jogo): buffers pequenos.
        let handle = start_trace(name, FLUSH_MS, 16, 32)?;
        let mut freq = 0i64;
        // SAFETY: saída local.
        let _ = unsafe { QueryPerformanceFrequency(&raw mut freq) };
        let shared = Arc::new(Shared {
            // Two flush periods: a batch never waits longer for a missing buffer callback.
            flush_ticks: (freq.max(1) * i64::from(2 * FLUSH_MS) / 1000).max(1),
            ..Shared::default()
        });
        // Built first: if the consumer cannot start, `Drop` stops the session.
        let mut s = Self {
            handle,
            name: name.into(),
            shared,
            consumer: None,
            target: None,
            freq: freq.max(1),
        };
        s.consumer = Some(consume("etw", &s.name, &s.shared)?);
        Ok(s)
    }

    /// The session is still delivering (`false`: another program stopped it).
    fn alive(&self) -> bool {
        self.consumer.as_ref().is_some_and(|c| !c.is_finished())
    }

    /// Enables `guid` for `pid` (PID filter), and with a non-empty `ids` also an event-ID filter
    /// so the provider drops the other events before they are written. `None` disables it.
    fn enable(&self, guid: &GUID, pid: Option<u32>, level: u8, ids: &[u16]) -> WIN32_ERROR {
        match pid {
            Some(_) => enable_provider(self.handle, guid, pid, level, ids),
            None => disable_provider(self.handle, guid),
        }
    }

    /// Enables `guid` for `pid` with the event-ID filter, or with the PID filter only (all
    /// events, `TRACE_LEVEL_VERBOSE`) if this Windows rejects it: `classify` drops the rest.
    fn enable_filtered(&self, guid: &GUID, pid: u32, level: u8, ids: &[u16]) -> WIN32_ERROR {
        let e = self.enable(guid, Some(pid), level, ids);
        if e == ERROR_SUCCESS || ids.is_empty() {
            return e;
        }
        crate::debug::debug_log!(
            "etw",
            "event-ID filter rejected ({}): PID filter only",
            windows::core::Error::from_hresult(e.to_hresult()).message()
        );
        self.enable(guid, Some(pid), TRACE_LEVEL_VERBOSE as u8, &[])
    }

    fn disable(&self, guid: &GUID) {
        let _ = self.enable(guid, None, 0, &[]);
    }

    /// Liga os providers só para `pid` (ou desliga tudo com `None`). Troca de jogo = desliga e
    /// liga de novo com o filtro novo. Eventos já recebidos de outro PID são descartados.
    /// An error once the session was stopped from outside: the FPS moves to the RTSS sources.
    pub fn target(&mut self, pid: Option<u32>) -> Result<(), String> {
        if !self.alive() {
            self.target = None;
            return Err(STOPPED.into());
        }
        if self.target == pid {
            return Ok(());
        }
        if self.target.is_some() {
            self.disable(&DXGI);
            self.disable(&PCL);
            self.disable(&INTEL_PRESENTMON);
        }
        self.shared
            .target
            .store(pid.unwrap_or(0), Ordering::Relaxed);
        self.target = pid;
        let Some(pid) = pid else {
            return Ok(());
        };
        let e = self.enable_filtered(
            &DXGI,
            pid,
            TRACE_LEVEL_INFORMATION as u8,
            &[DXGI_PRESENT_START, DXGI_PRESENT_STOP],
        );
        if e == ERROR_SUCCESS {
            // PCL (Reflex) e Intel-PresentMon (FSR FG, XeSS-FG, AFMF) só existem em jogos que os
            // registram: falha ao ligar não é erro da fonte. PCL events are TraceLogging (all
            // with ID 0 and no level): PID filter and `TRACE_LEVEL_VERBOSE` only.
            let _ = self.enable(&PCL, Some(pid), TRACE_LEVEL_VERBOSE as u8, &[]);
            let _ = self.enable_filtered(
                &INTEL_PRESENTMON,
                pid,
                TRACE_LEVEL_VERBOSE as u8,
                &[PM_PRESENT_FRAME_TYPE, PM_FLIP_FRAME_TYPE, PM_APP_SIM_START],
            );
            Ok(())
        } else {
            self.target = None;
            self.shared.target.store(0, Ordering::Relaxed);
            Err(format!(
                "enable DXGI provider: {}",
                windows::core::Error::from_hresult(e.to_hresult()).message()
            ))
        }
    }

    /// Move os eventos recebidos para `out`; devolve quantos foram descartados (caixa cheia).
    /// Troca os vetores em O(1) sob o mutex (sem alocar nem encolher segurando o lock do ETW).
    pub fn drain(&self, out: &mut Vec<Event>) -> u64 {
        out.clear();
        if out.capacity() > 4096 {
            out.shrink_to(1024);
        }
        let mut inbox = self
            .shared
            .inbox
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        std::mem::swap(out, &mut inbox.events);
        std::mem::take(&mut inbox.dropped)
    }

    /// Frequência do QPC (ticks por segundo).
    pub fn freq(&self) -> i64 {
        self.freq
    }

    /// Microssegundos de `qpc` até agora (0 se o carimbo for do "futuro").
    #[cfg(test)]
    pub fn age_us(&self, qpc: i64) -> u64 {
        ticks_us(qpc_now().saturating_sub(qpc), self.freq)
    }
}

/// Ticks do QPC em µs (0 para negativos).
pub fn ticks_us(ticks: i64, freq: i64) -> u64 {
    if ticks <= 0 || freq <= 0 {
        return 0;
    }
    (i128::from(ticks) * 1_000_000 / i128::from(freq)).min(i128::from(u64::MAX)) as u64
}

impl Drop for Session {
    fn drop(&mut self) {
        // Stopping the session also disables its providers.
        let _ = stop_by_name(&self.name);
        if let Some(c) = self.consumer.take() {
            let _ = c.join();
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Metadados TraceLogging de um evento com campos `(nome, InType)`.
    pub(crate) fn tl_meta(name: &str, fields: &[(&str, u8)]) -> Vec<u8> {
        let mut m = vec![0, 0, 0]; // tamanho (abaixo) + 1 byte de extensão
        m.extend_from_slice(name.as_bytes());
        m.push(0);
        for (f, t) in fields {
            m.extend_from_slice(f.as_bytes());
            m.push(0);
            m.push(*t);
        }
        let n = m.len() as u16;
        m[..2].copy_from_slice(&n.to_le_bytes());
        m
    }

    pub(crate) fn pcl_v1(marker: u32, frame: u64) -> (Vec<u8>, Vec<u8>) {
        let meta = tl_meta("PCLStatsEvent", &[("Marker", 8), ("FrameID", 10)]);
        let mut d = marker.to_le_bytes().to_vec();
        d.extend_from_slice(&frame.to_le_bytes());
        (meta, d)
    }

    pub(crate) fn pcl_v3(marker: u32, frame: u64, value: i32) -> (Vec<u8>, Vec<u8>) {
        let meta = tl_meta(
            "PCLStatsEventV3",
            &[("Marker", 8), ("FrameID", 10), ("Value", 7)],
        );
        let mut d = marker.to_le_bytes().to_vec();
        d.extend_from_slice(&frame.to_le_bytes());
        d.extend_from_slice(&value.to_le_bytes());
        (meta, d)
    }

    #[test]
    fn present_do_dxgi() {
        // Ponteiro da swap chain (8 bytes) + Flags 0; em 32 bits, ponteiro de 4 + Flags 0.
        let mut d = 0x1234_5678_9ABC_u64.to_le_bytes().to_vec();
        d.extend(0u32.to_le_bytes());
        let mut d32 = 0x5678_9ABC_u32.to_le_bytes().to_vec();
        d32.extend(0u32.to_le_bytes());
        assert_eq!(
            classify(&DXGI, 42, true, &d, None),
            Some(Kind::Present {
                swapchain: 0x1234_5678_9ABC
            })
        );
        assert_eq!(
            classify(&DXGI, 42, false, &d32, None),
            Some(Kind::Present {
                swapchain: 0x5678_9ABC
            })
        );
        assert_eq!(
            classify(&DXGI, 43, true, &0i32.to_le_bytes(), None),
            Some(Kind::PresentStop { ok: true })
        );
        assert_eq!(
            classify(&DXGI, 43, true, &(-1i32).to_le_bytes(), None),
            Some(Kind::PresentStop { ok: false })
        );
        assert_eq!(classify(&DXGI, 43, true, &[0, 0], None), None);
        assert_eq!(classify(&DXGI, 44, true, &d, None), None);
        assert_eq!(classify(&DXGI, 42, true, &d[..3], None), None);
        assert_eq!(classify(&DXGI, 42, true, &d[..8], None), None);
        // DXGI_PRESENT_TEST: não é frame.
        d[8] = 1;
        assert_eq!(classify(&DXGI, 42, true, &d, None), None);
    }

    #[test]
    fn marcadores_do_pcl() {
        let (m, d) = pcl_v1(0, 77);
        assert_eq!(
            classify(&PCL, 0, true, &d, Some(&m)),
            Some(Kind::SimStart { frame_id: Some(77) })
        );
        let (m, d) = pcl_v1(5, 77);
        assert_eq!(
            classify(&PCL, 0, true, &d, Some(&m)),
            Some(Kind::PresentEnd { frame_id: 77 })
        );
        let (m, d) = pcl_v1(4, 77);
        assert_eq!(
            classify(&PCL, 0, true, &d, Some(&m)),
            Some(Kind::AppPresentStart { frame_id: 77 })
        );
        let (m, d) = pcl_v1(4, 0);
        assert_eq!(classify(&PCL, 0, true, &d, Some(&m)), None);
        let (m, d) = pcl_v1(5, 0);
        assert_eq!(classify(&PCL, 0, true, &d, Some(&m)), None);
        let (m, d) = pcl_v1(3, 77);
        assert_eq!(classify(&PCL, 0, true, &d, Some(&m)), None);
        let (m, d) = pcl_v3(22, 77, 4);
        assert_eq!(
            classify(&PCL, 0, true, &d, Some(&m)),
            Some(Kind::Multiplier(4))
        );
        let (m, d) = pcl_v3(22, 77, -1);
        assert_eq!(classify(&PCL, 0, true, &d, Some(&m)), None);
        // Outro provider com o mesmo evento: ignorado.
        let (m, d) = pcl_v1(0, 1);
        assert_eq!(classify(&DXGI, 0, true, &d, Some(&m)), None);
        // Sem metadados ou payload curto.
        assert_eq!(classify(&PCL, 0, true, &d, None), None);
        assert_eq!(classify(&PCL, 0, true, &d[..2], Some(&m)), None);
    }

    #[test]
    fn eventos_do_intel_presentmon() {
        // PresentFrameType_Info v0 (5 bytes) e v1 (9 bytes).
        assert_eq!(
            classify(
                &INTEL_PRESENTMON,
                PM_PRESENT_FRAME_TYPE,
                true,
                &[1, 0, 0, 0, 1],
                None
            ),
            Some(Kind::PmFrame { generated: false })
        );
        for ft in [
            PM_FT_INTEL_XEFG,
            PM_FT_AMD_AFMF,
            PM_FT_AMD_FSR_FG,
            PM_FT_NVIDIA_DLSS,
        ] {
            assert_eq!(
                classify(
                    &INTEL_PRESENTMON,
                    PM_PRESENT_FRAME_TYPE,
                    true,
                    &[1, 0, 0, 0, ft, 9, 0, 0, 0],
                    None
                ),
                Some(Kind::PmFrame { generated: true })
            );
        }
        // Repeated (2) e Unspecified (0) são ignorados.
        assert_eq!(
            classify(
                &INTEL_PRESENTMON,
                PM_PRESENT_FRAME_TYPE,
                true,
                &[1, 0, 0, 0, 2],
                None
            ),
            None
        );
        // FlipFrameType_Info (17 bytes, FrameType em +16).
        let mut flip = [0u8; 17];
        flip[16] = PM_FT_AMD_AFMF;
        assert_eq!(
            classify(&INTEL_PRESENTMON, PM_FLIP_FRAME_TYPE, true, &flip, None),
            Some(Kind::PmFrame { generated: true })
        );
        // AppSimulationStart_Info (4 bytes).
        assert_eq!(
            classify(
                &INTEL_PRESENTMON,
                PM_APP_SIM_START,
                true,
                &[7, 0, 0, 0],
                None
            ),
            Some(Kind::PmSimStart)
        );
        // Payloads curtos nunca entram em pânico.
        assert_eq!(
            classify(
                &INTEL_PRESENTMON,
                PM_PRESENT_FRAME_TYPE,
                true,
                &[1, 2, 3],
                None
            ),
            None
        );
        assert_eq!(
            classify(&INTEL_PRESENTMON, PM_FLIP_FRAME_TYPE, true, &[0; 16], None),
            None
        );
        assert_eq!(
            classify(&INTEL_PRESENTMON, PM_APP_SIM_START, true, &[1, 2], None),
            None
        );
    }

    #[test]
    fn metadados_com_outtype_tag_e_array() {
        // Marker com OutType (0x80) e tag (OutType 0x80 + 2 bytes); depois um array: fim.
        let mut m = vec![0, 0, 0x81, 0x01];
        m.extend_from_slice(b"Ev\0Marker\0");
        m.extend_from_slice(&[8 | 0x80, 0x80 | 1, 0x85, 0x01]);
        m.extend_from_slice(b"Arr\0");
        m.push(8 | 0x20);
        m.extend_from_slice(b"Depois\0");
        m.push(8);
        let n = m.len() as u16;
        m[..2].copy_from_slice(&n.to_le_bytes());
        let (name, f) = tl_fields(&m, true).expect("metadados");
        assert_eq!(name, b"Ev");
        assert_eq!(f.as_slice(), [(&b"Marker"[..], 0, 4)]);
    }

    /// More top-level fields than the stack array holds: the first `MAX_TL_FIELDS` are kept
    /// (their offsets unchanged), the rest are not read, nothing panics.
    #[test]
    fn metadata_with_more_fields_than_the_stack_array() {
        let names: Vec<String> = (0..MAX_TL_FIELDS + 4).map(|i| format!("F{i}")).collect();
        let fields: Vec<(&str, u8)> = names.iter().map(|n| (n.as_str(), 8)).collect();
        let m = tl_meta("Ev", &fields);
        let (_, f) = tl_fields(&m, true).expect("metadata");
        assert_eq!(f.as_slice().len(), MAX_TL_FIELDS);
        for (i, &(name, off, size)) in f.as_slice().iter().enumerate() {
            assert_eq!((name, off, size), (names[i].as_bytes(), 4 * i, 4));
        }
    }

    /// Runs for every frame marker on the ETW consumer thread (thousands per second at high
    /// FPS): classifying DXGI, PCL and Intel-PresentMon events never touches the heap.
    #[test]
    fn classify_does_not_allocate() {
        let (m1, d1) = pcl_v1(5, 77);
        let (m3, d3) = pcl_v3(22, 77, 3);
        let mut present = 0x1234_u64.to_le_bytes().to_vec();
        present.extend(0u32.to_le_bytes());
        let (kinds, n) = crate::alloc_count::allocations(|| {
            [
                classify(&PCL, 0, true, &d1, Some(&m1)),
                classify(&PCL, 0, true, &d3, Some(&m3)),
                classify(&DXGI, DXGI_PRESENT_START, true, &present, None),
                classify(&DXGI, DXGI_PRESENT_STOP, true, &0i32.to_le_bytes(), None),
                classify(
                    &INTEL_PRESENTMON,
                    PM_APP_SIM_START,
                    true,
                    &[1, 0, 0, 0],
                    None,
                ),
            ]
        });
        assert_eq!(n, 0, "classify allocated {n} time(s)");
        assert_eq!(
            kinds,
            [
                Some(Kind::PresentEnd { frame_id: 77 }),
                Some(Kind::Multiplier(3)),
                Some(Kind::Present { swapchain: 0x1234 }),
                Some(Kind::PresentStop { ok: true }),
                Some(Kind::PmSimStart),
            ]
        );
    }

    /// The event-ID filter words have the exact bytes of `EVENT_FILTER_EVENT_ID` (header plus
    /// `Count` IDs) and the size ETW expects (`FIELD_OFFSET(Events[Count])`).
    #[test]
    fn event_id_filter_matches_the_windows_layout() {
        use windows::Win32::System::Diagnostics::Etw::EVENT_FILTER_EVENT_ID;
        assert_eq!(std::mem::offset_of!(EVENT_FILTER_EVENT_ID, Count), 2);
        assert_eq!(std::mem::offset_of!(EVENT_FILTER_EVENT_ID, Events), 4);
        assert_eq!(align_of::<EVENT_FILTER_EVENT_ID>(), align_of::<u16>());
        let bytes = |w: &[u16]| -> Vec<u8> { w.iter().flat_map(|x| x.to_le_bytes()).collect() };
        let (f, size) = event_id_filter(&[DXGI_PRESENT_START, DXGI_PRESENT_STOP]);
        assert_eq!(size, 8);
        assert_eq!(bytes(&f)[..size as usize], [1, 0, 2, 0, 42, 0, 43, 0]);
        let (f, size) =
            event_id_filter(&[PM_PRESENT_FRAME_TYPE, PM_FLIP_FRAME_TYPE, PM_APP_SIM_START]);
        assert_eq!(size, 10);
        assert_eq!(
            bytes(&f)[..size as usize],
            [1, 0, 3, 0, 1, 0, 2, 0, 0x34, 0]
        );
        // One ID: the same bytes as the Windows struct with `Count` = 1.
        let one = EVENT_FILTER_EVENT_ID {
            FilterIn: 1,
            Reserved: 0,
            Count: 1,
            Events: [DXGI_PRESENT_START],
        };
        let (f, size) = event_id_filter(&[DXGI_PRESENT_START]);
        assert_eq!(size as usize, size_of::<EVENT_FILTER_EVENT_ID>());
        let mut want = vec![one.FilterIn, one.Reserved];
        want.extend(one.Count.to_le_bytes());
        want.extend(one.Events[0].to_le_bytes());
        assert_eq!(bytes(&f)[..size as usize], want[..]);
    }

    /// The consumer hands its batch over in one piece, keeps the batch capacity, and never grows
    /// the inbox past `MAX_INBOX` (the excess is counted).
    #[test]
    fn batch_hand_over_caps_the_inbox() {
        let shared = Shared::default();
        let ev = Event {
            pid: 1,
            tid: 2,
            qpc: 3,
            kind: Kind::PmSimStart,
        };
        let mut batch = vec![ev; 10];
        shared.hand_over(&mut batch);
        assert!(batch.is_empty() && batch.capacity() >= 10);
        shared
            .inbox
            .lock()
            .expect("inbox")
            .events
            .resize(MAX_INBOX - 4, ev);
        batch.extend([ev; 10]);
        shared.hand_over(&mut batch);
        let inbox = shared.inbox.lock().expect("inbox");
        assert_eq!((inbox.events.len(), inbox.dropped), (MAX_INBOX, 6));
    }

    #[test]
    fn tempo_em_microssegundos() {
        assert_eq!(ticks_us(10_000_000, 10_000_000), 1_000_000);
        assert_eq!(ticks_us(-5, 10_000_000), 0);
        assert_eq!(ticks_us(i64::MAX, 1), u64::MAX);
    }

    /// Os eventos vêm de processos quaisquer (o filtro é por PID, e o payload é do jogo):
    /// qualquer conteúdo vira `None` ou um `Kind` coerente, sem pânico.
    #[test]
    fn fuzz_eventos_etw() {
        let seeds: Vec<Vec<u8>> = [
            pcl_v1(0, 9),
            pcl_v1(4, 9),
            pcl_v1(5, 9),
            pcl_v3(22, 9, 4),
            pcl_v1(3, 1),
        ]
        .into_iter()
        .map(|(m, d)| {
            // [len(meta) u16][meta][data]
            let mut b = (m.len() as u16).to_le_bytes().to_vec();
            b.extend(m);
            b.extend(d);
            b
        })
        .collect();
        crate::fuzz::run("eventos_etw", &seeds, 512, |r, b| {
            let n = b
                .get(..2)
                .map_or(0, |x| usize::from(u16::from_le_bytes([x[0], x[1]])));
            let rest = b.get(2..).unwrap_or(&[]);
            let (meta, data) = rest.split_at(n.min(rest.len()));
            let ptr64 = r.chance(2);
            match classify(&PCL, 0, ptr64, data, Some(meta)) {
                None | Some(Kind::SimStart { .. }) => {}
                Some(Kind::PresentEnd { frame_id } | Kind::AppPresentStart { frame_id }) => {
                    assert!(frame_id > 0);
                }
                Some(Kind::Multiplier(v)) => assert!((1..=16).contains(&v)),
                Some(
                    Kind::Present { .. }
                    | Kind::PresentStop { .. }
                    | Kind::PmSimStart
                    | Kind::PmFrame { .. },
                ) => {
                    panic!("evento fora do PCL")
                }
            }
            for pm_id in [
                PM_PRESENT_FRAME_TYPE,
                PM_FLIP_FRAME_TYPE,
                PM_APP_SIM_START,
                99,
            ] {
                match classify(&INTEL_PRESENTMON, pm_id, ptr64, data, None) {
                    None | Some(Kind::PmSimStart | Kind::PmFrame { .. }) => {}
                    Some(other) => panic!("evento fora do Intel-PresentMon: {other:?}"),
                }
            }
            let _ = classify(&DXGI, 42, ptr64, data, None);
            let _ = classify(&DXGI, 43, ptr64, data, None);
            if let Some((_, f)) = tl_fields(meta, ptr64) {
                assert!(f.as_slice().len() <= MAX_TL_FIELDS);
                for &(_, off, size) in f.as_slice() {
                    assert!(size <= 16 && off <= 16 * 16);
                }
            }
        });
    }

    /// Sessão real com um processo D3D11 (o `fps_probe`): frames por DXGI, entrega em ~100 ms.
    /// Terminal elevado; `cargo build --release --example fps_probe` antes.
    #[test]
    #[ignore = "precisa de terminal elevado e do fps_probe compilado"]
    fn sessao_real_com_fps_probe() {
        let Some(probe) = crate::collect::probe_tests::probe_exe() else {
            return;
        };
        let mut child = std::process::Command::new(&probe)
            .args(["--fps", "100", "--seconds", "8"])
            .spawn()
            .expect("fps_probe");
        let mut s = Session::start_named("wintop-fps-teste").expect("sessão (elevado?)");
        s.target(Some(child.id())).expect("target");
        std::thread::sleep(std::time::Duration::from_secs(2));
        let mut ev = Vec::new();
        s.drain(&mut ev);
        ev.clear();
        let t = std::time::Instant::now();
        let mut ages = Vec::new();
        while t.elapsed() < std::time::Duration::from_secs(3) {
            std::thread::sleep(std::time::Duration::from_millis(50));
            // `drain` replaces its output: collect each delivery into the running total.
            let mut got = Vec::new();
            s.drain(&mut got);
            if let Some(last) = got.last() {
                ages.push(s.age_us(last.qpc));
            }
            ev.extend(got);
        }
        let _ = child.kill();
        let _ = child.wait();
        let qpc: Vec<i64> = ev
            .iter()
            .filter(|e| matches!(e.kind, Kind::Present { .. }))
            .map(|e| e.qpc)
            .collect();
        // Rate from the timestamps: the events arrive in blocks, so the wall-clock window holds
        // part of a block at each end.
        let span = qpc.last().zip(qpc.first()).map_or(0, |(b, a)| b - a);
        let secs = ticks_us(span, s.freq()) as f64 / 1e6;
        let rate = (qpc.len().saturating_sub(1)) as f64 / secs;
        ages.sort_unstable();
        let med = ages.get(ages.len() / 2).copied().unwrap_or(u64::MAX);
        eprintln!("{rate:.1} presents/s over {secs:.2} s; median age at delivery: {med} µs");
        assert!(secs > 1.5, "events over {secs} s only");
        // 100 FPS with a 50 ms stutter every 100 frames = 96.15 FPS.
        assert!((90.0..=100.0).contains(&rate), "{rate}");
        assert!(med < 400_000, "entrega lenta: {med} µs");
    }

    /// Windows gives the number of a stopped session to the next one started: after another
    /// program stops ours, nothing here may reach that other session.
    #[test]
    #[ignore = "needs an elevated terminal"]
    fn a_stopped_session_leaves_the_next_one_alone() {
        let (ours, other) = ("wintop-fps-stale-test", "wintop-fps-stale-other");
        let mut checked = false;
        // Another program may take the number in between: try again.
        for _ in 0..10 {
            let mut s = Session::start_named(ours).expect("session (elevated?)");
            assert_eq!(stop_by_name(ours), ERROR_SUCCESS);
            let start = std::time::Instant::now();
            while s.alive() {
                assert!(start.elapsed().as_secs() < 5, "the consumer did not end");
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            let h = start_trace(other, FLUSH_MS, 16, 32).expect("second session");
            let same = h.Value == s.handle.Value;
            let target = s.target(Some(std::process::id()));
            drop(s);
            let stopped = stop_by_name(other);
            println!("same number: {same}, target: {target:?}, the other session: {stopped:?}");
            assert_eq!(stopped, ERROR_SUCCESS, "the other session was stopped");
            assert!(target.is_err(), "providers enabled on a dead session");
            if same {
                checked = true;
                break;
            }
        }
        assert!(checked, "the number was never reused: nothing was checked");
    }
}
