//! Temperatura dos discos (thread lenta: cada leitura leva até 156 ms nos HDDs).
//!
//! - nativa: `StorageDeviceTemperatureProperty` (NVMe e alguns SATA), a cada 10 s;
//! - SMART: `IOCTL_STORAGE_PREDICT_FAILURE`, atributo 194 (senão 190), a cada 60 s;
//! - HDD em repouso (`GetDevicePowerState`) não é lido, para não acordá-lo;
//! - Storage Space: máximo dos membros do pool dele.
//!
//! Offsets conferidos com o MSVC (winioctl.h) na Etapa 0.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{GENERIC_READ, GENERIC_WRITE};
use windows::Win32::System::Ioctl::{IOCTL_STORAGE_PREDICT_FAILURE, SMART_RCV_DRIVE_DATA};

use super::disk::{Handle, Inventory, PoolId, discover_all, refresh, space_of};
use crate::debug::debug_log;
use crate::model::{Bus, DiskTemp, Metric, Missing, fail, neutral};

const PROP_TEMPERATURE: u32 = 52; // StorageDeviceTemperatureProperty
const TEMP_NOT_REPORTED: i16 = i16::MIN; // STORAGE_TEMPERATURE_VALUE_NOT_REPORTED
// STORAGE_TEMPERATURE_DATA_DESCRIPTOR / STORAGE_TEMPERATURE_INFO
const T_INFO_COUNT: usize = 12;
const T_INFO: usize = 24;
const T_INFO_SIZE: usize = 16;
const T_TEMP: usize = 2;
/// STORAGE_PREDICT_FAILURE { ULONG PredictFailure; UCHAR VendorSpecific[512]; }.
const PREDICT_SIZE: usize = 516;
/// SENDCMDOUTPARAMS (#pragma pack(1)): 4 (cBufferSize) + 12 (DriverStatus) + 512 (bBuffer).
const SMART_RCV_OUT_SIZE: usize = 528;

const NATIVE_EVERY: Duration = Duration::from_secs(10);
const SMART_EVERY: Duration = Duration::from_secs(60);
/// Causa de falha sem acesso (não elevado). Fonte única: `usb_without_smart` a reconhece pelo
/// final da mensagem para não confundir falta de elevação com USB sem SMART.
const NO_ACCESS: &str = "no read/write access (not elevated?)";
const REDISCOVER: Duration = Duration::from_secs(60);
/// Falha do SMART com leitura boa antes: mantém o último valor (SSD SATA em economia de energia
/// recusa a consulta às vezes por minutos, e o disco está bem). As primeiras `SMART_QUICK`
/// tentativas vêm a cada `SMART_RETRY`, depois no ritmo normal; só sem nenhuma leitura boa por
/// `SMART_GRACE` a métrica vira falha.
const SMART_RETRY: Duration = Duration::from_secs(10);
const SMART_QUICK: u8 = 3;
const SMART_GRACE: Duration = Duration::from_secs(600);

/// `SENDCMDINPARAMS` (#pragma pack(1), 33 bytes) para `SMART_RCV_DRIVE_DATA` (`READ_ATTRIBUTES`).
/// Reserva quando `IOCTL_STORAGE_PREDICT_FAILURE` (0x2D1100) devolve `ERROR_GEN_FAILURE` (0x1F)
/// em controladoras/SSDs SATA (ele manda só `SMART READ DATA` 0xD0, sem `RETURN STATUS`).
fn smart_rcv_params(number: u32) -> [u8; 33] {
    let mut p = [0u8; 33];
    p[..4].copy_from_slice(&512u32.to_le_bytes()); // cBufferSize = READ_ATTRIBUTE_BUFFER_SIZE
    p[4] = 0xD0; // bFeaturesReg = READ_ATTRIBUTES
    p[5] = 1; // bSectorCountReg
    p[6] = 1; // bSectorNumberReg
    p[7] = 0x4F; // bCylLowReg = SMART_CYL_LOW
    p[8] = 0xC2; // bCylHighReg = SMART_CYL_HI
    p[9] = 0xA0; // bDriveHeadReg
    p[10] = 0xB0; // bCommandReg = SMART_CMD
    p[12] = number as u8; // bDriveNumber
    p
}

/// Temperatura do `SENDCMDOUTPARAMS` devolvido por `SMART_RCV_DRIVE_DATA`.
fn parse_smart_rcv(b: &[u8]) -> Result<(u8, u8), String> {
    let drv_err = *b
        .get(4)
        .ok_or_else(|| "SMART_RCV response too short".to_string())?;
    if drv_err != 0 {
        let ide_err = b.get(5).copied().unwrap_or(0);
        return Err(format!(
            "SMART_RCV driver error 0x{drv_err:X} (IDE 0x{ide_err:X})"
        ));
    }
    b.get(16..)
        .and_then(smart_temp)
        .ok_or_else(|| "no temperature sensor (SMART_RCV 194/190)".to_string())
}

/// Primeira temperatura reportada (índice 0 = composta no NVMe), ignorando "não reportado".
fn native_temp(b: &[u8]) -> Option<i16> {
    let count = usize::from(u16::from_le_bytes(
        b.get(T_INFO_COUNT..T_INFO_COUNT + 2)?.try_into().ok()?,
    ));
    // Não passa do que cabe no buffer (contagem corrompida não vira 65 mil voltas).
    let count = count.min(b.len().saturating_sub(T_INFO) / T_INFO_SIZE);
    (0..count).find_map(|i| {
        let off = T_INFO + i * T_INFO_SIZE + T_TEMP;
        let t = i16::from_le_bytes(b.get(off..off + 2)?.try_into().ok()?);
        (t != TEMP_NOT_REPORTED).then_some(t)
    })
}

/// Temperatura SMART: 30 atributos de 12 bytes após 2 bytes de revisão; valor bruto no byte 5.
fn smart_temp(vendor: &[u8]) -> Option<(u8, u8)> {
    let attr = |want: u8| {
        (0..30).find_map(|i| {
            let b = 2 + i * 12;
            let a = vendor.get(b..b + 12)?;
            (a[0] == want && a[5] > 0).then_some((want, a[5]))
        })
    };
    attr(194).or_else(|| attr(190))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Method {
    Unknown,
    Native,
    Smart,
    /// Nem nativa nem SMART responderam: nova tentativa no ritmo do SMART.
    None,
    /// USB bridge with neither a native sensor nor SMART pass-through: never queried again
    /// (no RW open every 60 s); a disk plugged into the same number is a new state.
    Unsupported,
}

struct State {
    method: Method,
    last: Option<Instant>,
    value: Metric<i16>,
    source: &'static str,
    /// Falhas seguidas do SMART desde a última leitura boa.
    smart_fails: u8,
    /// Última leitura boa do SMART.
    smart_ok_at: Option<Instant>,
    /// Previsão de falha do SMART (`PredictFailure`): `Ok(true)` = o disco prevê falha.
    health: Metric<bool>,
    health_at: Option<Instant>,
}

impl State {
    fn new() -> Self {
        Self {
            method: Method::Unknown,
            last: None,
            value: fail("not read yet"),
            source: "",
            smart_fails: 0,
            smart_ok_at: None,
            health: neutral("not read yet"),
            health_at: None,
        }
    }

    fn due(&self, now: Instant) -> bool {
        let every = match self.method {
            Method::Smart | Method::None if (1..=SMART_QUICK).contains(&self.smart_fails) => {
                SMART_RETRY
            }
            Method::Smart | Method::None => SMART_EVERY,
            Method::Unknown | Method::Native => NATIVE_EVERY,
            Method::Unsupported => return false,
        };
        self.last.is_none_or(|t| now.duration_since(t) >= every)
    }
}

pub struct DiskTempCollector {
    disks: Vec<(Inventory, State)>,
    discovered: Instant,
    /// Last list, reused while no drive is due (cleared on any read or rediscovery).
    cached: Option<Vec<DiskTemp>>,
}

impl DiskTempCollector {
    pub fn new() -> Self {
        Self {
            disks: discover_all()
                .into_iter()
                .map(|d| (d, State::new()))
                .collect(),
            discovered: Instant::now(),
            cached: None,
        }
    }

    fn rediscover(&mut self) {
        self.discovered = Instant::now();
        // O estado volta pelo número; o de um disco perdido é descartado (o número pode ser
        // de outro disco agora).
        let mut inv = Vec::with_capacity(self.disks.len());
        let mut states = Vec::with_capacity(self.disks.len());
        for (d, st) in self.disks.drain(..) {
            if !d.is_lost() {
                states.push((d.number(), st));
            }
            inv.push(d);
        }
        refresh(&mut inv);
        self.disks = inv
            .into_iter()
            .map(|d| {
                let st = states
                    .iter()
                    .position(|(n, _)| *n == d.number())
                    .map_or_else(State::new, |i| states.swap_remove(i).1);
                (d, st)
            })
            .collect();
    }

    pub fn read(&mut self, stop: &AtomicBool) -> Metric<Vec<DiskTemp>> {
        if self.discovered.elapsed() >= REDISCOVER || self.disks.iter().any(|(d, _)| d.is_lost()) {
            self.rediscover();
            self.cached = None;
        }
        if self.disks.is_empty() {
            return fail("no physical disk could be opened");
        }
        let now = Instant::now();
        let spaces = self.spaces();
        for (d, st) in &mut self.disks {
            // Cada HDD leva até ~156 ms: a parada do motor não espera a volta inteira.
            if stop.load(Ordering::Relaxed) {
                break;
            }
            // With several pools, the member disk itself says which one it belongs to.
            if d.is_pool_member() && !spaces.is_empty() && space_of(&spaces, d.pool()).is_err() {
                let before = d.pool().clone();
                d.read_pool(now);
                if *d.pool() != before {
                    self.cached = None;
                }
            }
            if !st.due(now) {
                continue;
            }
            st.last = Some(now);
            self.cached = None;
            if d.bus() == Some(Bus::Spaces) {
                // O disco virtual não é lido; só confere que continua existindo, no ritmo do
                // SMART (its temperature comes from the members).
                st.method = Method::None;
                let _ = d.check_alive();
                continue;
            }
            read_one(d, st, now);
        }
        // No drive was due: nothing changed since the last list.
        if let Some(list) = &self.cached {
            return Ok(list.clone());
        }
        let list = self.build();
        self.cached = Some(list.clone());
        Ok(list)
    }

    /// Virtual disks, with the pool of each one.
    fn spaces(&self) -> Vec<(u32, Metric<PoolId>)> {
        self.disks
            .iter()
            .filter(|(d, _)| d.bus() == Some(Bus::Spaces))
            .map(|(d, _)| (d.number(), d.pool().clone()))
            .collect()
    }

    fn build(&self) -> Vec<DiskTemp> {
        let spaces = self.spaces();
        // Each member: the virtual disk it belongs to and its temperature.
        let members: Vec<(Metric<u32>, &Metric<i16>)> = self
            .disks
            .iter()
            .filter(|(d, _)| d.is_pool_member())
            .map(|(d, st)| (space_of(&spaces, d.pool()), &st.value))
            .collect();
        // Discos cujo layout ainda não foi lido porque estavam em repouso: podem ser membros.
        let unknown_asleep = self.disks.iter().any(|(d, _)| d.has_unknown_pool_status());
        self.disks
            .iter()
            .map(|(d, st)| {
                if d.bus() == Some(Bus::Spaces) {
                    DiskTemp {
                        number: d.number(),
                        model: d.model().map(str::to_string),
                        // Several virtual disks in one pool share its members.
                        celsius: pool_temp(&space_of(&spaces, d.pool()), &members, unknown_asleep),
                        source: "pool members",
                        health: neutral("see the member disks"),
                        space: None,
                    }
                } else {
                    DiskTemp {
                        number: d.number(),
                        model: d.model().map(str::to_string),
                        celsius: st.value.clone(),
                        source: st.source,
                        health: st.health.clone(),
                        space: d.is_pool_member().then(|| space_of(&spaces, d.pool())),
                    }
                }
            })
            .collect()
    }
}

/// Highest temperature among the members of `space`. `members`: every member disk (virtual disk
/// it belongs to, temperature). `unknown_asleep`: há discos em repouso cujo layout (membro ou
/// não) ainda não foi lido.
fn pool_temp(
    space: &Metric<u32>,
    members: &[(Metric<u32>, &Metric<i16>)],
    unknown_asleep: bool,
) -> Metric<i16> {
    let space = space.as_ref().map_err(Clone::clone)?;
    let own: Vec<&Metric<i16>> = members
        .iter()
        .filter(|(s, _)| s.as_ref() == Ok(space))
        .map(|(_, t)| *t)
        .collect();
    if let Some(max) = own.iter().filter_map(|m| m.as_ref().ok()).max() {
        return Ok(*max);
    }
    // No member known, and some disk could not say its pool: that is the cause.
    if own.is_empty()
        && let Some(cause) = members.iter().find_map(|(s, _)| s.as_ref().err())
    {
        return Err(cause.clone());
    }
    let members = own;
    let all_asleep = members
        .iter()
        .all(|m| matches!(m, Err(Missing::Neutral(_))));
    if (members.is_empty() && unknown_asleep) || (!members.is_empty() && all_asleep) {
        return neutral("asleep");
    }
    fail("no member temperature")
}

/// Falha de acesso ao handle RW ou do IOCTL de SMART.
#[derive(Clone)]
enum RwError {
    NoAccess,
    /// The metadata handle no longer answers: the RW handle (opened by number) is not opened.
    Lost,
    Ioctl(String),
}

const DISK_REMOVED: &str = "disk removed";

/// Fronteira de I/O da leitura de temperatura/SMART (testável sem hardware físico).
/// Each query fills the caller's (stack) buffer and returns the bytes written.
trait DiskTempIo {
    fn awake(&mut self) -> Option<bool>;
    fn reread_if_asleep(&mut self);
    fn native_temp(&mut self, out: &mut [u8]) -> Result<usize, String>;
    fn predict_failure(&mut self, out: &mut [u8]) -> Result<usize, RwError>;
    fn smart_rcv(&mut self, drive: u32, out: &mut [u8]) -> Result<usize, RwError>;
    /// Confere se o disco ainda é o mesmo e continua presente (marca perdido em caso negativo).
    fn check_alive(&mut self) -> bool;
}

struct WinDiskTempIo<'a> {
    inv: &'a mut Inventory,
    meta: &'a Handle,
    /// Handle de leitura/escrita aberto sob demanda e reaproveitado no fallback `SMART_RCV`.
    rw: Option<Result<Handle, RwError>>,
}

impl<'a> WinDiskTempIo<'a> {
    fn new(inv: &'a mut Inventory, meta: &'a Handle) -> Self {
        Self {
            inv,
            meta,
            rw: None,
        }
    }

    /// The RW handle is opened by number, so the metadata handle is confirmed first: after a
    /// removal, another disk may hold the number and must never be read under this one's name.
    /// Done here (only when SMART/health needs RW) instead of before every read.
    fn rw_handle(&mut self) -> Result<&Handle, RwError> {
        if self.rw.is_none() {
            let rw = if self.check_alive() {
                Handle::open(self.inv.number(), GENERIC_READ.0 | GENERIC_WRITE.0)
                    .ok_or(RwError::NoAccess)
            } else {
                Err(RwError::Lost)
            };
            self.rw = Some(rw);
        }
        match &self.rw {
            Some(Ok(h)) => Ok(h),
            Some(Err(e)) => Err(e.clone()),
            None => Err(RwError::Lost),
        }
    }
}

impl DiskTempIo for WinDiskTempIo<'_> {
    fn awake(&mut self) -> Option<bool> {
        self.meta.awake()
    }

    fn reread_if_asleep(&mut self) {
        self.inv.reread_if_was_asleep(self.meta);
    }

    fn native_temp(&mut self, out: &mut [u8]) -> Result<usize, String> {
        self.meta.property_into(PROP_TEMPERATURE, out)
    }

    fn predict_failure(&mut self, out: &mut [u8]) -> Result<usize, RwError> {
        self.rw_handle()?
            .ioctl_into(IOCTL_STORAGE_PREDICT_FAILURE, None, out)
            .map_err(RwError::Ioctl)
    }

    fn smart_rcv(&mut self, drive: u32, out: &mut [u8]) -> Result<usize, RwError> {
        let params = smart_rcv_params(drive);
        self.rw_handle()?
            .ioctl_into(SMART_RCV_DRIVE_DATA, Some(&params), out)
            .map_err(RwError::Ioctl)
    }

    fn check_alive(&mut self) -> bool {
        // `meta` é o handle em uso; confere via propriedade do dispositivo ou reabertura.
        if self.meta.property_into(0, &mut [0u8; 1024]).is_ok() {
            true
        } else {
            self.inv.mark_lost();
            false
        }
    }
}

fn read_one(d: &mut Inventory, st: &mut State, now: Instant) {
    let usb = d.bus() == Some(crate::model::Bus::Usb);
    // No liveness IOCTL up front (one less query per read, none at all before the power state
    // of a sleeping disk). A dead held handle (disk removed, maybe another disk on the same
    // number) is never read through a new handle: a failed native query checks it, and the RW
    // handle opened by number checks it first (`rw_handle`). Without a held handle (USB),
    // `with_handle` checks the model on the one handle it opens.
    let number = d.number();
    let model = d.model().unwrap_or("?").to_string();
    let opened = d.with_handle(|inv, meta| {
        let mut io = WinDiskTempIo::new(inv, meta);
        read_with_io(number, &model, st, &mut io, now);
        if usb && !inv.is_lost() {
            usb_without_smart(st);
        }
    });
    if opened.is_none() {
        st.value = fail(DISK_REMOVED);
    }
}

fn read_with_io(number: u32, model: &str, st: &mut State, io: &mut impl DiskTempIo, now: Instant) {
    // Repouso primeiro: um HDD parado (ou SSD SATA em DevSleep/D3 informado pelo Windows) não
    // recebe consulta de temperatura nem SMART.
    let awake = io.awake();
    if awake == Some(false) {
        // A stale handle of a removed disk may keep answering "asleep": confirm it (cached
        // descriptor query, does not spin the disk up), as every read did before.
        if !io.check_alive() {
            st.value = fail(DISK_REMOVED);
            return;
        }
        st.smart_fails = 0;
        st.value = neutral("asleep");
        return;
    }
    let (health_done, lost) = read_temp_io(number, model, st, io, awake, now);
    // Discos SATA já leram `PredictFailure` dentro do mesmo `IOCTL_STORAGE_PREDICT_FAILURE` da
    // temperatura (evita disparar o mesmo IOCTL duas vezes seguidas na controladora SATA). Só
    // discos com temperatura nativa precisam desta consulta separada.
    if !health_done
        && !lost
        && st
            .health_at
            .is_none_or(|t| now.duration_since(t) >= SMART_EVERY)
    {
        let mut buf = [0u8; PREDICT_SIZE];
        let h = match io.predict_failure(&mut buf) {
            Ok(n) => parse_predict(&buf[..n]),
            Err(RwError::NoAccess) => fail(NO_ACCESS),
            Err(RwError::Lost) => {
                st.value = fail(DISK_REMOVED);
                return;
            }
            Err(RwError::Ioctl(_)) => neutral("not reported by the drive"),
        };
        update_health(st, h, now);
    }
}

fn parse_predict(b: &[u8]) -> Metric<bool> {
    b.get(..4)
        .map(|v| u32::from_le_bytes([v[0], v[1], v[2], v[3]]) != 0)
        .map_or_else(|| fail("response too short"), Ok)
}

/// Atualiza `st.health` sem apagar um "OK" já lido se a consulta falhou (o disco não ficou
/// doente por uma consulta recusada; uma previsão de falha lida de verdade sempre aparece).
fn update_health(st: &mut State, h: Metric<bool>, now: Instant) {
    st.health_at = Some(now);
    if h.is_ok() || st.health.is_err() {
        st.health = h;
    }
}

/// Lê a temperatura; devolve `(smart_ja_consultado, disco_perdido)`.
fn read_temp_io(
    number: u32,
    model: &str,
    st: &mut State,
    io: &mut impl DiskTempIo,
    awake: Option<bool>,
    now: Instant,
) -> (bool, bool) {
    // Acordou depois de ter sido visto em repouso: relê o layout (membro do pool) agora.
    io.reread_if_asleep();
    if st.method != Method::Smart {
        let mut buf = [0u8; 1024];
        let native = io.native_temp(&mut buf);
        match native.as_ref().ok().and_then(|&n| native_temp(&buf[..n])) {
            Some(t) => {
                st.method = Method::Native;
                st.value = Ok(t);
                st.source = "native";
                return (false, false);
            }
            // Disco com sensor nativo que falhou agora: não cai no SMART (handle de escrita).
            None if st.method == Method::Native => {
                let lost = !io.check_alive();
                let cause = native.err().unwrap_or_else(|| "no native reading".into());
                debug_log!("disk_temp", "disk {number} native temp failed: {cause}");
                st.value = fail(cause);
                return (false, lost);
            }
            None => {}
        }
    }
    // Sem temperatura nativa: SMART (exige handle de leitura e escrita). Uma única chamada de
    // `IOCTL_STORAGE_PREDICT_FAILURE` já traz tanto `PredictFailure` (bytes 0..4) quanto os
    // atributos SMART (bytes 4..516). Se ela falhar (ex.: 0x1F em SSD SATA / controladora
    // Marvell), tenta `SMART_RCV_DRIVE_DATA` (0x07C088) no mesmo handle.
    let mut buf = [0u8; SMART_RCV_OUT_SIZE];
    let smart = match io.predict_failure(&mut buf[..PREDICT_SIZE]) {
        Err(RwError::NoAccess) => {
            update_health(st, fail(NO_ACCESS), now);
            Err(NO_ACCESS.to_string())
        }
        Err(RwError::Lost) => Err(DISK_REMOVED.to_string()),
        Ok(n) => {
            update_health(st, parse_predict(&buf[..n]), now);
            buf[..n]
                .get(4..)
                .and_then(smart_temp)
                .ok_or_else(|| "no temperature sensor (native or SMART 194/190)".to_string())
        }
        Err(RwError::Ioctl(e1)) => {
            update_health(st, neutral("not reported by the drive"), now);
            buf.fill(0);
            match io.smart_rcv(number, &mut buf) {
                Ok(n) => match parse_smart_rcv(&buf[..n]) {
                    Ok(t) => {
                        debug_log!(
                            "disk_temp",
                            "disk {number} ({model}) PREDICT_FAILURE failed ({e1}, awake={awake:?}); \
                             SMART_RCV_DRIVE_DATA fallback succeeded ({} °C)",
                            t.1
                        );
                        Ok(t)
                    }
                    Err(e2) => {
                        debug_log!(
                            "disk_temp",
                            "disk {number} ({model}) SMART failed (awake={awake:?}): \
                             PREDICT_FAILURE=[{e1}], SMART_RCV=[{e2}]"
                        );
                        Err(e1)
                    }
                },
                Err(RwError::NoAccess) => Err(NO_ACCESS.to_string()),
                Err(RwError::Lost) => Err(DISK_REMOVED.to_string()),
                Err(RwError::Ioctl(e2)) => {
                    debug_log!(
                        "disk_temp",
                        "disk {number} ({model}) SMART failed (awake={awake:?}): \
                         PREDICT_FAILURE=[{e1}], SMART_RCV=[{e2}]"
                    );
                    Err(e1)
                }
            }
        }
    };
    let mut lost = false;
    match smart {
        Ok((id, c)) => {
            st.method = Method::Smart;
            st.smart_fails = 0;
            st.smart_ok_at = Some(now);
            st.value = Ok(i16::from(c));
            st.source = if id == 194 { "SMART 194" } else { "SMART 190" };
        }
        Err(e) => {
            // O disco sumiu (ou foi trocado): sai na redescoberta.
            lost = !io.check_alive();
            if st.method == Method::Unknown {
                st.method = Method::None;
            }
            // Falha passageira depois de leituras boas: segura o último valor por enquanto.
            if smart_tolerated(st, lost, now) {
                st.smart_fails = st.smart_fails.saturating_add(1);
                let age = st
                    .smart_ok_at
                    .map_or(0, |t| now.duration_since(t).as_secs());
                debug_log!(
                    "disk_temp",
                    "disk {number} ({model}) SMART error tolerated (#{}, last ok {age}s ago, \
                     awake={awake:?}): {e}",
                    st.smart_fails
                );
                return (true, lost);
            }
            // Na partida (sem leitura boa ainda), tenta mais cedo nas primeiras falhas em vez
            // de esperar 60 s. Depois da janela de tolerância vencida, volta ao ritmo normal.
            if st.method == Method::None && !lost && st.smart_fails < SMART_QUICK {
                st.smart_fails = st.smart_fails.saturating_add(1);
            } else {
                st.smart_fails = 0;
            }
            st.value = fail(format!("SMART: {e}"));
        }
    }
    (true, lost)
}

/// Pendrives, leitores de cartão e a maioria das pontes USB não têm sensor nativo nem repassam
/// o SMART (`ERROR_INVALID_FUNCTION`): sem nenhuma leitura boa até agora, a falha vira o estado
/// neutro "n/a" e a saúde também, and the drive is not queried again (`Method::Unsupported`:
/// no read/write open of the bridge every 60 s). Uma ponte que já respondeu e passa a falhar
/// continua sendo falha.
fn usb_without_smart(st: &mut State) {
    // Sem acesso (não elevado) continua falha: não é limitação do USB.
    let unsupported = matches!(&st.value, Err(Missing::Fail(m)) if !m.ends_with(NO_ACCESS));
    if st.method == Method::None && unsupported {
        st.method = Method::Unsupported;
        st.value = neutral("n/a");
        st.smart_fails = 0;
        if matches!(st.health, Err(Missing::Fail(_))) {
            st.health = neutral("n/a");
        }
    }
}

/// Falha do SMART que não aparece: já houve leitura boa há menos de `SMART_GRACE` e o disco
/// continua lá.
fn smart_tolerated(st: &State, lost: bool, now: Instant) -> bool {
    st.method == Method::Smart
        && st.value.is_ok()
        && !lost
        && st
            .smart_ok_at
            .is_some_and(|t| now.duration_since(t) < SMART_GRACE)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Pendrive (BR28 UDISK no Windows 10): sem sensor nativo e com o SMART recusado
    /// (`ERROR_INVALID_FUNCTION`) vira "n/a"; sem acesso continua falha; uma ponte que já leu
    /// e passa a falhar também.
    #[test]
    fn usb_sem_smart_e_estado_neutro() {
        let mut st = State::new();
        st.method = Method::None;
        st.value = fail("SMART: IOCTL 0x2D1100: error 0x1");
        st.health = fail("x");
        st.smart_fails = 2;
        usb_without_smart(&mut st);
        assert_eq!(st.value, neutral("n/a"));
        assert_eq!(st.health, neutral("n/a"));
        assert_eq!(st.smart_fails, 0);
        // Unsupported bridge: no more read/write opens, not even at the SMART pace.
        let t0 = Instant::now();
        st.last = Some(t0);
        assert!(!st.due(t0 + SMART_EVERY * 100));
        st.method = Method::None;
        st.value = fail("SMART: no read/write access (not elevated?)");
        usb_without_smart(&mut st);
        assert!(matches!(st.value, Err(Missing::Fail(_))));
        st.method = Method::Smart;
        st.value = fail("SMART: IOCTL 0x2D1100: error 0x1F");
        usb_without_smart(&mut st);
        assert!(matches!(st.value, Err(Missing::Fail(_))));
    }

    #[test]
    fn smart_recusado_por_minutos_nao_vira_falha() {
        let mut st = State::new();
        st.method = Method::Smart;
        st.value = Ok(37);
        let t0 = Instant::now();
        st.smart_ok_at = Some(t0);
        // Recusas por 9 minutos: o último valor fica.
        assert!(smart_tolerated(&st, false, t0 + Duration::from_secs(540)));
        // Passou do prazo, ou o disco sumiu: aparece.
        assert!(!smart_tolerated(&st, false, t0 + SMART_GRACE));
        assert!(!smart_tolerated(&st, true, t0));
        // Depois das tentativas rápidas, volta ao ritmo normal (sem consultar a cada 10 s).
        st.last = Some(t0);
        st.smart_fails = SMART_QUICK + 1;
        assert!(!st.due(t0 + SMART_RETRY));
        assert!(st.due(t0 + SMART_EVERY));
    }

    #[test]
    fn temperatura_nativa_ignora_nao_reportado() {
        let mut b = vec![0u8; T_INFO + 2 * T_INFO_SIZE];
        b[T_INFO_COUNT..T_INFO_COUNT + 2].copy_from_slice(&2u16.to_le_bytes());
        b[T_INFO + T_TEMP..T_INFO + T_TEMP + 2].copy_from_slice(&TEMP_NOT_REPORTED.to_le_bytes());
        let second = T_INFO + T_INFO_SIZE + T_TEMP;
        b[second..second + 2].copy_from_slice(&41i16.to_le_bytes());
        assert_eq!(native_temp(&b), Some(41));
        b[T_INFO_COUNT..T_INFO_COUNT + 2].copy_from_slice(&0u16.to_le_bytes());
        assert_eq!(native_temp(&b), None);
        assert_eq!(native_temp(&[0u8; 4]), None);
    }

    #[test]
    fn smart_falha_passageira_reduz_o_intervalo() {
        let mut st = State::new();
        st.method = Method::Smart;
        st.value = Ok(40);
        let t0 = Instant::now();
        st.last = Some(t0);
        assert!(!st.due(t0 + SMART_RETRY));
        st.smart_fails = 1;
        assert!(st.due(t0 + SMART_RETRY));
    }

    #[test]
    fn fuzz_temperatura_nativa_e_smart() {
        let mut n = vec![0u8; T_INFO + 2 * T_INFO_SIZE];
        n[T_INFO_COUNT..T_INFO_COUNT + 2].copy_from_slice(&2u16.to_le_bytes());
        n[T_INFO + T_TEMP..T_INFO + T_TEMP + 2].copy_from_slice(&38i16.to_le_bytes());
        let mut s = vec![0u8; PREDICT_SIZE];
        s[2] = 194;
        s[2 + 5] = 35;
        crate::fuzz::run("temperatura", &[n, s], 1024, |_, b| {
            if let Some(t) = native_temp(b) {
                assert_ne!(t, TEMP_NOT_REPORTED);
            }
            if let Some((id, v)) = smart_temp(b) {
                assert!(matches!(id, 190 | 194) && v > 0);
            }
        });
    }

    #[test]
    fn smart_prefere_194() {
        let mut v = vec![0u8; 2 + 30 * 12];
        v[2] = 190;
        v[2 + 5] = 30;
        v[2 + 12] = 194;
        v[2 + 12 + 5] = 35;
        assert_eq!(smart_temp(&v), Some((194, 35)));
        v[2 + 12] = 0;
        assert_eq!(smart_temp(&v), Some((190, 30)));
    }

    #[test]
    fn temperatura_do_pool() {
        let pool_temp = |members: &[&Metric<i16>], unknown_asleep| {
            let members: Vec<_> = members.iter().map(|m| (Ok(8), *m)).collect();
            pool_temp(&Ok(8), &members, unknown_asleep)
        };
        let (a, b): (Metric<i16>, Metric<i16>) = (Ok(35), Ok(41));
        let asleep: Metric<i16> = neutral("asleep");
        let bad: Metric<i16> = fail("x");
        assert_eq!(pool_temp(&[&a, &asleep, &b], false), Ok(41));
        assert_eq!(pool_temp(&[&asleep, &asleep], false), neutral("asleep"));
        assert!(matches!(
            pool_temp(&[&asleep, &bad], false),
            Err(Missing::Fail(_))
        ));
        // Todos os membros dormiam na descoberta: o layout não foi lido, o pool está em repouso.
        assert_eq!(pool_temp(&[], true), neutral("asleep"));
        assert!(matches!(pool_temp(&[], false), Err(Missing::Fail(_))));
    }

    #[test]
    fn each_pool_has_the_temperature_of_its_own_members() {
        let (cool, hot): (Metric<i16>, Metric<i16>) = (Ok(35), Ok(41));
        let members = [(Ok(9), &hot), (Ok(10), &cool), (neutral("asleep"), &hot)];
        assert_eq!(pool_temp(&Ok(9), &members, false), Ok(41));
        assert_eq!(pool_temp(&Ok(10), &members, false), Ok(35));
        // No member found: the cause is the disk that could not say its pool.
        assert_eq!(pool_temp(&Ok(11), &members, false), neutral("asleep"));
        assert_eq!(pool_temp(&fail("x"), &members, false), fail("x"));
    }

    #[test]
    fn smart_rcv_parametros_e_leitura() {
        let p = smart_rcv_params(2);
        assert_eq!(u32::from_le_bytes(p[..4].try_into().unwrap()), 512);
        assert_eq!(
            (p[4], p[7], p[8], p[10], p[12]),
            (0xD0, 0x4F, 0xC2, 0xB0, 2)
        );
        // Resposta válida com atributo 194 = 38 °C (offset 16 do bBuffer + 2 revisão + 5 raw).
        let mut out = vec![0u8; SMART_RCV_OUT_SIZE];
        out[16 + 2] = 194;
        out[16 + 2 + 5] = 38;
        assert_eq!(parse_smart_rcv(&out), Ok((194, 38)));
        // Erro reportado pelo driver no DriverStatus (offset 4).
        out[4] = 3;
        out[5] = 0x51;
        assert!(parse_smart_rcv(&out).unwrap_err().contains("0x3"));
        // Buffer curto demais.
        assert!(parse_smart_rcv(&[0u8; 3]).is_err());
    }

    struct FakeDiskIo {
        awake: Option<bool>,
        alive: bool,
        reread_calls: u32,
        native: Result<Vec<u8>, String>,
        predict: Result<Vec<u8>, String>,
        predict_no_access: bool,
        smart_rcv: Result<Vec<u8>, String>,
        predict_calls: u32,
        smart_rcv_calls: u32,
        alive_calls: u32,
        /// The RW handle refuses to open because the metadata handle is dead.
        rw_lost: bool,
    }

    fn fill(src: &Result<Vec<u8>, String>, out: &mut [u8]) -> Result<usize, String> {
        src.as_ref().map_err(Clone::clone).map(|b| {
            let n = b.len().min(out.len());
            out[..n].copy_from_slice(&b[..n]);
            n
        })
    }

    impl FakeDiskIo {
        fn new() -> Self {
            Self {
                awake: Some(true),
                alive: true,
                reread_calls: 0,
                native: Err("not supported".into()),
                predict: Err("IOCTL 0x2D1100: error 0x1F".into()),
                predict_no_access: false,
                smart_rcv: Err("not supported".into()),
                predict_calls: 0,
                smart_rcv_calls: 0,
                alive_calls: 0,
                rw_lost: false,
            }
        }
    }

    impl DiskTempIo for FakeDiskIo {
        fn awake(&mut self) -> Option<bool> {
            self.awake
        }
        fn reread_if_asleep(&mut self) {
            self.reread_calls += 1;
        }
        fn native_temp(&mut self, out: &mut [u8]) -> Result<usize, String> {
            fill(&self.native, out)
        }
        fn predict_failure(&mut self, out: &mut [u8]) -> Result<usize, RwError> {
            self.predict_calls += 1;
            if self.rw_lost {
                Err(RwError::Lost)
            } else if self.predict_no_access {
                Err(RwError::NoAccess)
            } else {
                fill(&self.predict, out).map_err(RwError::Ioctl)
            }
        }
        fn smart_rcv(&mut self, _drive: u32, out: &mut [u8]) -> Result<usize, RwError> {
            self.smart_rcv_calls += 1;
            if self.rw_lost {
                return Err(RwError::Lost);
            }
            fill(&self.smart_rcv, out).map_err(RwError::Ioctl)
        }
        fn check_alive(&mut self) -> bool {
            self.alive_calls += 1;
            self.alive
        }
    }

    fn native_buf(c: i16) -> Vec<u8> {
        let mut b = vec![0u8; T_INFO + T_INFO_SIZE];
        b[T_INFO_COUNT..T_INFO_COUNT + 2].copy_from_slice(&1u16.to_le_bytes());
        b[T_INFO + T_TEMP..T_INFO + T_TEMP + 2].copy_from_slice(&c.to_le_bytes());
        b
    }

    fn smart_rcv_buf(attr: u8, c: u8) -> Vec<u8> {
        let mut b = vec![0u8; SMART_RCV_OUT_SIZE];
        b[16 + 2] = attr;
        b[16 + 2 + 5] = c;
        b
    }

    #[test]
    fn maquina_de_estados_nativa_smart_fallback_repouso_e_tolerancia() {
        let t0 = Instant::now();
        // 1) Disco em repouso: não consulta temperatura nem SMART.
        let mut st = State::new();
        let mut io = FakeDiskIo::new();
        io.awake = Some(false);
        read_with_io(0, "HDD", &mut st, &mut io, t0);
        assert_eq!(st.value, neutral("asleep"));
        assert_eq!(io.predict_calls, 0);
        assert_eq!(io.reread_calls, 0);

        // 2) Sensor nativo funciona e lê health separado; falha futura no nativo não cai no SMART.
        let mut st = State::new();
        let mut io = FakeDiskIo::new();
        io.native = Ok(native_buf(43));
        io.predict = Ok(vec![0u8; PREDICT_SIZE]); // PredictFailure = 0 (OK)
        read_with_io(1, "NVMe", &mut st, &mut io, t0);
        assert_eq!(st.value, Ok(43));
        assert_eq!(st.source, "native");
        assert_eq!(st.health, Ok(false));
        assert_eq!(io.predict_calls, 1);

        // Nativo falha: fica em erro sem chamar SMART/SMART_RCV, e health OK anterior sobrevive.
        io.native = Err("IOCTL failed".into());
        read_with_io(1, "NVMe", &mut st, &mut io, t0 + NATIVE_EVERY);
        assert!(matches!(st.value, Err(Missing::Fail(_))));
        assert_eq!(io.predict_calls, 1);
        assert_eq!(io.smart_rcv_calls, 0);
        assert_eq!(st.health, Ok(false));

        // 3) SSD SATA onde PREDICT_FAILURE dá 0x1F, fallback SMART_RCV_DRIVE_DATA funciona;
        //    falha passageira dentro de SMART_GRACE mantém última temperatura e reduz o ritmo.
        let mut st = State::new();
        let mut io = FakeDiskIo::new();
        io.smart_rcv = Ok(smart_rcv_buf(194, 36));
        read_with_io(2, "Netac SSD", &mut st, &mut io, t0);
        assert_eq!(st.value, Ok(36));
        assert_eq!(st.source, "SMART 194");
        assert_eq!(io.smart_rcv_calls, 1);

        io.smart_rcv = Err("busy".into());
        let t1 = t0 + SMART_EVERY;
        read_with_io(2, "Netac SSD", &mut st, &mut io, t1);
        assert_eq!(st.value, Ok(36), "erro dentro de SMART_GRACE é tolerado");
        assert_eq!(st.smart_fails, 1);

        // Passou de SMART_GRACE: vira falha real.
        read_with_io(2, "Netac SSD", &mut st, &mut io, t0 + SMART_GRACE);
        assert!(matches!(st.value, Err(Missing::Fail(_))));

        // 4) Disco removido durante erro SMART: não tolera, falha na hora.
        let mut st = State::new();
        let mut io = FakeDiskIo::new();
        io.smart_rcv = Ok(smart_rcv_buf(190, 41));
        read_with_io(3, "USB SSD", &mut st, &mut io, t0);
        assert_eq!(st.value, Ok(41));
        io.smart_rcv = Err("gone".into());
        io.alive = false;
        read_with_io(3, "USB SSD", &mut st, &mut io, t0 + Duration::from_secs(5));
        assert!(matches!(st.value, Err(Missing::Fail(_))));
    }

    /// Liveness without the old up-front query: an awake disk gets none, a disk reported asleep
    /// is confirmed (a removed disk's stale handle must not read "asleep" forever), and a dead
    /// metadata handle never lets the RW handle open by number (another disk may own it).
    #[test]
    fn liveness_only_when_needed_and_never_reads_another_disk() {
        let t0 = Instant::now();
        let mut st = State::new();
        let mut io = FakeDiskIo::new();
        io.native = Ok(native_buf(40));
        io.predict = Ok(vec![0u8; PREDICT_SIZE]);
        read_with_io(0, "NVMe", &mut st, &mut io, t0);
        assert_eq!(st.value, Ok(40));
        assert_eq!(io.alive_calls, 0);

        let mut st = State::new();
        let mut io = FakeDiskIo::new();
        io.awake = Some(false);
        read_with_io(1, "HDD", &mut st, &mut io, t0);
        assert_eq!(st.value, neutral("asleep"));
        assert_eq!((io.alive_calls, io.predict_calls), (1, 0));
        io.alive = false;
        read_with_io(1, "HDD", &mut st, &mut io, t0 + SMART_EVERY);
        assert_eq!(st.value, fail(DISK_REMOVED));
        assert_eq!(io.predict_calls, 0);

        // SMART disk with a good reading; the held handle dies: no tolerance, no SMART_RCV.
        let mut st = State::new();
        let mut io = FakeDiskIo::new();
        io.smart_rcv = Ok(smart_rcv_buf(194, 33));
        read_with_io(2, "HDD", &mut st, &mut io, t0);
        assert_eq!(st.value, Ok(33));
        io.awake = None;
        io.alive = false;
        io.rw_lost = true;
        let rcv = io.smart_rcv_calls;
        read_with_io(2, "HDD", &mut st, &mut io, t0 + SMART_EVERY);
        assert_eq!(st.value, fail(format!("SMART: {DISK_REMOVED}")));
        assert_eq!(io.smart_rcv_calls, rcv);
    }
}
