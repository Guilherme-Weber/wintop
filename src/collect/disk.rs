//! Discos físicos: inventário (modelo, barramento, SSD/HDD, capacidade, membro de pool) e
//! atividade pelos contadores do driver (`IOCTL_DISK_PERFORMANCE`, a mesma fonte do PDH
//! `\PhysicalDisk(*)`, sem os ~54 MB de memória privada que o provedor do PDH reserva). Letras
//! das unidades pelas extensões de cada volume. As temperaturas entram na Etapa 2 (thread lenta).
//!
//! Offsets das estruturas conferidos com o compilador MSVC (winioctl.h) na Etapa 0.

use std::os::windows::io::{AsRawHandle, OwnedHandle};
use std::time::{Duration, Instant};

use windows::Win32::Devices::DeviceAndDriverInstallation::{
    DIGCF_DEVICEINTERFACE, DIGCF_PRESENT, HDEVINFO, SP_DEVICE_INTERFACE_DATA, SP_DEVINFO_DATA,
    SPDRP_FRIENDLYNAME, SetupDiDestroyDeviceInfoList, SetupDiEnumDeviceInterfaces,
    SetupDiGetClassDevsW, SetupDiGetDeviceInterfaceDetailW, SetupDiGetDeviceRegistryPropertyW,
};
use windows::Win32::Foundation::{ERROR_NO_MEDIA_IN_DRIVE, ERROR_NOT_READY, GENERIC_READ, HANDLE};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAGS_AND_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE, GetDriveTypeW,
    IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS, OPEN_EXISTING, ReadFile,
};
use windows::Win32::System::IO::{DeviceIoControl, OVERLAPPED};
use windows::Win32::System::Ioctl::{
    GUID_DEVINTERFACE_DISK, IOCTL_DISK_GET_DRIVE_GEOMETRY_EX, IOCTL_DISK_GET_DRIVE_LAYOUT_EX,
    IOCTL_DISK_GET_LENGTH_INFO, IOCTL_DISK_PERFORMANCE, IOCTL_STORAGE_GET_DEVICE_NUMBER,
    IOCTL_STORAGE_QUERY_PROPERTY, IOCTL_STORAGE_READ_CAPACITY,
};
use windows::Win32::System::Power::GetDevicePowerState;
use windows::core::{BOOL, PCWSTR};

use crate::model::{Bus, Disk, Metric, Missing, fail, neutral};
use crate::win::{self, own, wide};

const PROP_DEVICE: u32 = 0; // StorageDeviceProperty
const PROP_SEEK_PENALTY: u32 = 7; // StorageDeviceSeekPenaltyProperty

// STORAGE_DEVICE_DESCRIPTOR
const D_VENDOR_OFF: usize = 12;
const D_PRODUCT_OFF: usize = 16;
const D_BUS: usize = 28;
const D_RAW_LEN: usize = 32;
const D_RAW: usize = 36;
// DRIVE_LAYOUT_INFORMATION_EX / PARTITION_INFORMATION_EX
const L_STYLE: usize = 0;
const L_COUNT: usize = 4;
const L_ENTRIES: usize = 48;
const P_SIZE: usize = 144;
const P_START: usize = 8;
const P_GPT_TYPE: usize = 32;
const STYLE_GPT: u32 = 1;
/// GUID E75CAF8F-F680-4CEE-AFA3-B001E56EFC2D (Storage Spaces protective), em bytes.
const SPACES_PROTECTIVE: [u8; 16] = [
    0x8F, 0xAF, 0x5C, 0xE7, 0x80, 0xF6, 0xEE, 0x4C, 0xAF, 0xA3, 0xB0, 0x01, 0xE5, 0x6E, 0xFC, 0x2D,
];
/// Start of the protective partition on every member disk: signature, then the pool GUID with its
/// fields in big-endian order (not documented; checked against `Get-StoragePool`).
const POOL_SIGNATURE: &[u8; 8] = b"SPACEDB ";
const POOL_GUID: usize = 32;
const PAGEFILES_KEY: &str = r"SYSTEM\CurrentControlSet\Control\Session Manager\Memory Management";

/// Espaço livre dos volumes relido a cada 5 s (metadado do sistema de arquivos em memória: não
/// acorda o disco).
const FREE_EVERY: Duration = Duration::from_secs(5);

/// Nova tentativa de ler capacidade e layout de um HDD que estava em repouso.
const RETRY_ASLEEP: Duration = Duration::from_secs(60);

pub(super) struct Handle(OwnedHandle);

impl Handle {
    pub(super) fn open(n: u32, access: u32) -> Option<Self> {
        Self::open_wide(&physical_drive_path(n), access)
    }

    fn open_path(path: &str, access: u32) -> Option<Self> {
        Self::open_wide(&wide(path), access)
    }

    /// `path` must end with a NUL.
    fn open_wide(path: &[u16], access: u32) -> Option<Self> {
        debug_assert_eq!(path.last(), Some(&0));
        // SAFETY: caminho terminado em zero; o handle passa a ter dono.
        unsafe {
            CreateFileW(
                PCWSTR(path.as_ptr()),
                access,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                None,
                OPEN_EXISTING,
                FILE_FLAGS_AND_ATTRIBUTES(0),
                None,
            )
        }
        .ok()
        // SAFETY: CreateFileW teve sucesso; handle válido e sem outro dono.
        .map(|h| Self(unsafe { own(h) }))
    }

    fn raw(&self) -> HANDLE {
        HANDLE(self.0.as_raw_handle())
    }

    pub(super) fn ioctl_into(
        &self,
        code: u32,
        input: Option<&[u8]>,
        out: &mut [u8],
    ) -> Result<usize, String> {
        self.ioctl_raw(code, input, out).map_err(|e| e.1)
    }

    /// Como `ioctl_into`, com o código do Win32 junto da mensagem (para separar "sem mídia" ou
    /// "não suportado" de uma falha de verdade).
    fn ioctl_raw(
        &self,
        code: u32,
        input: Option<&[u8]>,
        out: &mut [u8],
    ) -> Result<usize, (u32, String)> {
        let mut ret = 0u32;
        // SAFETY: buffers locais com os tamanhos informados; chamada síncrona.
        unsafe {
            DeviceIoControl(
                self.raw(),
                code,
                input.map(|i| i.as_ptr().cast()),
                input.map_or(0, |i| i.len() as u32),
                Some(out.as_mut_ptr().cast()),
                out.len() as u32,
                Some(&raw mut ret),
                None,
            )
        }
        .map_err(|e| {
            let win32 = (e.code().0 & 0xFFFF) as u32;
            (win32, format!("IOCTL 0x{code:X}: error 0x{win32:X}"))
        })?;
        Ok((ret as usize).min(out.len()))
    }

    pub(super) fn ioctl(
        &self,
        code: u32,
        input: Option<&[u8]>,
        out_len: usize,
    ) -> Result<Vec<u8>, String> {
        let mut out = vec![0u8; out_len];
        let ret = self.ioctl_into(code, input, &mut out)?;
        out.truncate(ret);
        Ok(out)
    }

    /// STORAGE_PROPERTY_QUERY { PropertyId, QueryType = PropertyStandardQuery, ... }.
    pub(super) fn property(&self, id: u32) -> Result<Vec<u8>, String> {
        let mut out = vec![0u8; 1024];
        let n = self.property_into(id, &mut out)?;
        out.truncate(n);
        Ok(out)
    }

    /// Like `property`, into a caller buffer (stack); returns the bytes written.
    pub(super) fn property_into(&self, id: u32, out: &mut [u8]) -> Result<usize, String> {
        let mut q = [0u8; 12];
        q[..4].copy_from_slice(&id.to_le_bytes());
        self.ioctl_into(IOCTL_STORAGE_QUERY_PROPERTY, Some(&q), out)
    }

    /// Reads `out` from byte `offset` of the disk (both multiples of the sector size).
    fn read_at(&self, offset: u64, out: &mut [u8]) -> Result<usize, String> {
        let mut ov = OVERLAPPED::default();
        ov.Anonymous.Anonymous.Offset = offset as u32;
        ov.Anonymous.Anonymous.OffsetHigh = (offset >> 32) as u32;
        let mut n = 0u32;
        // SAFETY: synchronous handle; the local buffer and `ov` outlive the call.
        unsafe { ReadFile(self.raw(), Some(out), Some(&raw mut n), Some(&raw mut ov)) }
            .map_err(|e| format!("disk read: error 0x{:X}", e.code().0 & 0xFFFF))?;
        Ok((n as usize).min(out.len()))
    }

    /// `Some(true)` acordado, `Some(false)` em repouso, `None` sem resposta.
    pub(super) fn awake(&self) -> Option<bool> {
        let mut on = BOOL(1);
        // SAFETY: handle válido e ponteiro para BOOL.
        unsafe { GetDevicePowerState(self.raw(), &raw mut on) }
            .as_bool()
            .then(|| on.as_bool())
    }
}

/// `\\.\PhysicalDrive{n}` as NUL-terminated UTF-16 on the stack (`refresh` probes 64 numbers
/// a minute). 17 prefix units + up to 10 digits + NUL fit in 28.
fn physical_drive_path(n: u32) -> [u16; 28] {
    let mut out = [0u16; 28];
    let mut len = 0;
    for c in r"\\.\PhysicalDrive".encode_utf16() {
        out[len] = c;
        len += 1;
    }
    let mut digits = [0u16; 10];
    let mut count = 0;
    let mut v = n;
    loop {
        digits[count] = u16::from(b'0') + (v % 10) as u16;
        count += 1;
        v /= 10;
        if v == 0 {
            break;
        }
    }
    for &d in digits[..count].iter().rev() {
        out[len] = d;
        len += 1;
    }
    out
}

fn u32_at(b: &[u8], off: usize) -> Option<u32> {
    Some(u32::from_le_bytes(
        b.get(off..off.checked_add(4)?)?.try_into().ok()?,
    ))
}

fn cstr_at(b: &[u8], off: usize) -> String {
    if off == 0 || off >= b.len() {
        return String::new();
    }
    let end = b[off..]
        .iter()
        .position(|&c| c == 0)
        .map_or(b.len(), |p| off + p);
    String::from_utf8_lossy(&b[off..end]).trim().to_string()
}

/// Fabricante + modelo do `STORAGE_DEVICE_DESCRIPTOR` (sem repetir o fabricante).
fn model_name(desc: &[u8]) -> Option<String> {
    let vendor = cstr_at(desc, u32_at(desc, D_VENDOR_OFF)? as usize);
    let product = cstr_at(desc, u32_at(desc, D_PRODUCT_OFF)? as usize);
    let name = if vendor.is_empty() || product.starts_with(&vendor) {
        product
    } else {
        format!("{vendor} {product}")
    };
    (!name.is_empty()).then_some(name)
}

/// GUID of a storage pool, as Windows keeps it in memory.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct PoolId([u8; 16]);

impl PoolId {
    fn new(guid: &[u8]) -> Option<Self> {
        let g: [u8; 16] = guid.try_into().ok()?;
        (g != [0; 16]).then_some(Self(g))
    }

    /// Pool of a virtual disk: first field of the bus-specific data that the Storage Spaces
    /// driver adds to the `STORAGE_DEVICE_DESCRIPTOR` (the GUID of the virtual disk follows it).
    fn of_virtual_disk(desc: &[u8]) -> Option<Self> {
        if u32_at(desc, D_RAW_LEN)? < 32 {
            return None;
        }
        Self::new(desc.get(D_RAW..D_RAW + 16)?)
    }

    /// Pool of a member disk, from the start of its protective partition.
    fn of_member(header: &[u8]) -> Option<Self> {
        if !header.starts_with(POOL_SIGNATURE) {
            return None;
        }
        let mut g: [u8; 16] = header.get(POOL_GUID..POOL_GUID + 16)?.try_into().ok()?;
        g[..4].reverse();
        g[4..6].reverse();
        g[6..8].reverse();
        Self::new(&g)
    }
}

/// `true` se o layout GPT tem uma partição "Storage Spaces protective".
fn is_pool_member(layout: &[u8]) -> bool {
    pool_partition(layout).is_some()
}

/// Byte where the "Storage Spaces protective" partition of a GPT layout starts.
fn pool_partition(layout: &[u8]) -> Option<u64> {
    if u32_at(layout, L_STYLE) != Some(STYLE_GPT) {
        return None;
    }
    // O número de partições não passa do que cabe no buffer (entrada corrompida não vira um
    // laço de bilhões de voltas).
    let fits = layout.len().saturating_sub(L_ENTRIES) / P_SIZE;
    let count = (u32_at(layout, L_COUNT).unwrap_or(0) as usize).min(fits);
    (0..count)
        .map(|i| L_ENTRIES + i * P_SIZE)
        .find(|p| {
            let t = p + P_GPT_TYPE;
            layout.get(t..t + 16) == Some(&SPACES_PROTECTIVE[..])
        })
        .and_then(|p| u64_at(layout, p + P_START))
}

// DISK_PERFORMANCE (winioctl.h): tempos e QueryTime em unidades de 100 ns.
const P_BYTES_READ: usize = 0;
const P_BYTES_WRITTEN: usize = 8;
const P_READ_TIME: usize = 16;
const P_WRITE_TIME: usize = 24;
const P_IDLE_TIME: usize = 32;
const P_READ_COUNT: usize = 40;
const P_WRITE_COUNT: usize = 44;
const P_QUEUE_DEPTH: usize = 48;
const P_QUERY_TIME: usize = 56;
const PERF_SIZE: usize = 88;
// VOLUME_DISK_EXTENTS: contagem u32, extensões a partir do byte 8 (DISK_EXTENT de 24 bytes,
// DiskNumber u32 no início).
const X_COUNT: usize = 0;
const X_ENTRIES: usize = 8;
const X_SIZE: usize = 24;
const MAX_EXTENTS: usize = 32;
// GetDriveTypeW
const DRIVE_REMOVABLE: u32 = 2;
const DRIVE_FIXED: u32 = 3;

/// Redescoberta de discos (hot-plug) e das letras das unidades.
const REDISCOVER: Duration = Duration::from_secs(30);

/// Contadores brutos do `IOCTL_DISK_PERFORMANCE` (os mesmos de onde o PDH calcula
/// `\PhysicalDisk(*)`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct PerfSample {
    bytes_read: u64,
    bytes_written: u64,
    read_time: u64,
    write_time: u64,
    idle_time: u64,
    reads: u32,
    writes: u32,
    /// Pedidos na fila agora (não é contador: o valor do instante da leitura).
    queue: u32,
    query_time: u64,
}

fn u64_at(b: &[u8], off: usize) -> Option<u64> {
    Some(u64::from_le_bytes(
        b.get(off..off.checked_add(8)?)?.try_into().ok()?,
    ))
}

fn parse_perf(b: &[u8]) -> Option<PerfSample> {
    Some(PerfSample {
        bytes_read: u64_at(b, P_BYTES_READ)?,
        bytes_written: u64_at(b, P_BYTES_WRITTEN)?,
        read_time: u64_at(b, P_READ_TIME)?,
        write_time: u64_at(b, P_WRITE_TIME)?,
        idle_time: u64_at(b, P_IDLE_TIME)?,
        reads: u32_at(b, P_READ_COUNT)?,
        writes: u32_at(b, P_WRITE_COUNT)?,
        queue: u32_at(b, P_QUEUE_DEPTH)?,
        query_time: u64_at(b, P_QUERY_TIME)?,
    })
}

/// Atividade entre duas amostras: (tempo ativo %, leitura B/s, escrita B/s, resposta média s).
/// Igual ao PDH: ativo = 100 - ocioso/decorrido; resposta = tempo das transferências / número
/// de transferências (0 sem transferências). `None` se algum contador voltou (disco reiniciado).
fn activity(prev: &PerfSample, now: &PerfSample) -> Option<(f64, f64, f64, f64)> {
    let dt = now.query_time.checked_sub(prev.query_time)?;
    if dt == 0 {
        return None;
    }
    let secs = dt as f64 / 1e7;
    let idle = now.idle_time.checked_sub(prev.idle_time)?;
    let read = now.bytes_read.checked_sub(prev.bytes_read)?;
    let written = now.bytes_written.checked_sub(prev.bytes_written)?;
    // Somas checadas: contadores corrompidos (ou que saltam) viram "sem amostra", não pânico.
    let busy = now
        .read_time
        .checked_sub(prev.read_time)?
        .checked_add(now.write_time.checked_sub(prev.write_time)?)?;
    // Contagens de 32 bits: a volta é normal em uptime longo.
    let transfers = u64::from(now.reads.wrapping_sub(prev.reads))
        + u64::from(now.writes.wrapping_sub(prev.writes));
    let active = (100.0 - idle as f64 / dt as f64 * 100.0).clamp(0.0, 100.0);
    let response = if transfers == 0 {
        0.0
    } else {
        busy as f64 / 1e7 / transfers as f64
    };
    Some((active, read as f64 / secs, written as f64 / secs, response))
}

/// Transferências (leituras + gravações) por segundo entre duas amostras; contagens de 32 bits
/// dão a volta em uptime longo (como em `activity`).
fn iops(prev: &PerfSample, now: &PerfSample) -> f64 {
    let secs = now.query_time.saturating_sub(prev.query_time) as f64 / 1e7;
    if secs <= 0.0 {
        return 0.0;
    }
    let n = u64::from(now.reads.wrapping_sub(prev.reads))
        + u64::from(now.writes.wrapping_sub(prev.writes));
    n as f64 / secs
}

/// Discos de um `VOLUME_DISK_EXTENTS`.
fn parse_extents(b: &[u8]) -> Vec<u32> {
    let count = (u32_at(b, X_COUNT).unwrap_or(0) as usize).min(MAX_EXTENTS);
    let mut disks: Vec<u32> = (0..count)
        .filter_map(|i| u32_at(b, X_ENTRIES + i * X_SIZE))
        .collect();
    disks.sort_unstable();
    disks.dedup();
    disks
}

/// Letters that name a volume. `subst` letters (target `\??\D:` or `\??\D:\folder`) are left out:
/// one that points to a whole drive opens as that volume and would count its free space twice.
fn own_letters(devices: Vec<(char, String)>) -> impl Iterator<Item = char> {
    devices
        .into_iter()
        .filter(|(_, target)| !target.starts_with(r"\??\"))
        .map(|(letter, _)| letter)
}

/// Letters of the local drives (fixed and removable) by physical disk: `(disk, "C:")`.
/// Network and CD drives are left out (opening them may hang, or there is no disk).
fn volume_letters() -> Vec<(u32, String)> {
    let mut out = Vec::new();
    for letter in own_letters(super::proc_path::dos_devices()) {
        let root = wide(&format!(r"{letter}:\"));
        // SAFETY: caminho terminado em zero.
        let kind = unsafe { GetDriveTypeW(PCWSTR(root.as_ptr())) };
        if kind != DRIVE_FIXED && kind != DRIVE_REMOVABLE {
            continue;
        }
        let Some(vol) = Handle::open_path(&format!(r"\\.\{letter}:"), 0) else {
            continue;
        };
        let Ok(b) = vol.ioctl(
            IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS,
            None,
            X_ENTRIES + MAX_EXTENTS * X_SIZE,
        ) else {
            continue;
        };
        out.extend(
            parse_extents(&b)
                .into_iter()
                .map(|d| (d, format!("{letter}:"))),
        );
    }
    out
}

/// (ativo %, leitura B/s, escrita B/s, resposta s), IOPS e fila atual.
type Activity = ((f64, f64, f64, f64), f64, u32);

/// Inventário de um disco (lido na descoberta; capacidade e layout de novo se estava em repouso).
pub(super) struct Inventory {
    number: u32,
    model: Metric<String>,
    /// Modelo do próprio descritor (`model` pode ser o nome do PnP, com outro texto): é o que
    /// `alive` compara para reconhecer outro disco no mesmo número.
    desc_model: Option<String>,
    bus: Metric<Bus>,
    ssd: Metric<bool>,
    capacity: Metric<u64>,
    pool_member: Metric<bool>,
    /// Virtual disk: known from the discovery. Member: only after `read_pool`.
    pool: Metric<PoolId>,
    pool_tried: Option<Instant>,
    asleep_since: Option<Instant>,
    /// Handle de metadados mantido aberto; USB não (não impedir a remoção segura).
    handle: Option<Handle>,
    last: Option<PerfSample>,
    /// A última leitura falhou (disco removido?).
    lost: bool,
}

impl Inventory {
    pub(super) fn number(&self) -> u32 {
        self.number
    }

    pub(super) fn model(&self) -> Option<&str> {
        self.model.as_deref().ok()
    }

    pub(super) fn bus(&self) -> Option<Bus> {
        self.bus.as_ref().ok().copied()
    }

    pub(super) fn is_pool_member(&self) -> bool {
        self.pool_member == Ok(true)
    }

    pub(super) fn pool(&self) -> &Metric<PoolId> {
        &self.pool
    }

    /// Finds out which pool this member disk belongs to: one 4 KB read at the start of its
    /// protective partition, only while the disk is awake, at most once every `RETRY_ASLEEP`.
    pub(super) fn read_pool(&mut self, now: Instant) {
        if self
            .pool_tried
            .is_some_and(|t| now.duration_since(t) < RETRY_ASLEEP)
        {
            return;
        }
        self.pool_tried = Some(now);
        if let Some(pool) = self.with_handle(Self::member_pool) {
            self.pool = pool;
        }
    }

    fn member_pool(&mut self, meta: &Handle) -> Metric<PoolId> {
        /// Raw disk reads want an aligned buffer; 4096 also covers 4K-native disks.
        #[repr(align(4096))]
        struct Block([u8; 4096]);

        if meta.awake() == Some(false) {
            return neutral("asleep");
        }
        let Some(reader) = Handle::open(self.number, GENERIC_READ.0).filter(|h| self.same_model(h))
        else {
            return fail("no read access (not elevated?)");
        };
        let layout = reader
            .ioctl(
                IOCTL_DISK_GET_DRIVE_LAYOUT_EX,
                None,
                L_ENTRIES + 128 * P_SIZE,
            )
            .or_else(fail)?;
        let mut block = Block([0; 4096]);
        let header = match pool_partition(&layout) {
            Some(start) => {
                let n = reader.read_at(start, &mut block.0).or_else(fail)?;
                &block.0[..n]
            }
            None => &[],
        };
        PoolId::of_member(header).map_or_else(|| fail("no Storage Spaces header"), Ok)
    }

    pub(super) fn has_unknown_pool_status(&self) -> bool {
        matches!(self.pool_member, Err(crate::model::Missing::Neutral(_)))
    }

    pub(super) fn is_lost(&self) -> bool {
        self.lost
    }

    pub(super) fn mark_lost(&mut self) {
        self.lost = true;
        self.handle = None;
    }
    /// `names`: nomes amigáveis do PnP (`friendly_names`), preferidos ao do descritor.
    fn discover(n: u32, names: &[(u32, String)]) -> Option<Self> {
        let meta = Handle::open(n, 0)?;
        let desc = meta.property(PROP_DEVICE);
        let model = match names.iter().find(|(m, _)| *m == n) {
            Some((_, name)) => Ok(name.clone()),
            None => desc
                .as_deref()
                .map_err(Clone::clone)
                .and_then(|d| model_name(d).ok_or_else(|| "descriptor has no model".into()))
                .or_else(fail),
        };
        let bus = desc
            .as_deref()
            .map_err(Clone::clone)
            .and_then(|d| u32_at(d, D_BUS).ok_or_else(|| "descriptor too short".into()))
            .map(Bus::from_raw)
            .or_else(fail);
        let ssd = match meta.property(PROP_SEEK_PENALTY) {
            Ok(b) if b.len() > 8 => Ok(b[8] == 0),
            Ok(_) => fail("response too short"),
            // Pendrives, leitores de cartão e muitas pontes USB não respondem a esta consulta
            // (ERROR_INVALID_FUNCTION): o tipo de mídia não existe para eles, não é falha.
            Err(_) if bus == Ok(Bus::Usb) => neutral("n/a"),
            Err(e) => fail(e),
        };
        let pool = desc
            .as_deref()
            .ok()
            .filter(|_| bus == Ok(Bus::Spaces))
            .and_then(PoolId::of_virtual_disk)
            .map_or_else(|| fail("not read"), Ok);
        let mut inv = Self {
            number: n,
            model,
            desc_model: desc.as_deref().ok().and_then(model_name),
            bus,
            ssd,
            capacity: fail("not read"),
            pool_member: fail("not read"),
            pool,
            pool_tried: None,
            asleep_since: None,
            handle: None,
            last: None,
            lost: false,
        };
        inv.read_details(&meta);
        if inv.bus != Ok(Bus::Usb) {
            inv.handle = Some(meta);
        }
        Some(inv)
    }

    /// Capacidade e layout exigem leitura ou cache do kernel. Um HDD em repouso não é aberto com
    /// `GENERIC_READ` (para não acordá-lo): a capacidade fica `asleep`, mas `pool_member` ainda
    /// consulta `IOCTL_DISK_GET_DRIVE_LAYOUT_EX` no handle `access = 0` (servido do cache do
    /// `partmgr.sys`, sem acordar o disco) para manter membros do Storage Space agrupados desde a
    /// abertura.
    fn read_details(&mut self, meta: &Handle) {
        let cached_pool = meta
            .ioctl(
                IOCTL_DISK_GET_DRIVE_LAYOUT_EX,
                None,
                L_ENTRIES + 128 * P_SIZE,
            )
            .map(|l| is_pool_member(&l));
        let hdd = self.ssd == Ok(false);
        if hdd && meta.awake() == Some(false) {
            self.capacity = neutral("asleep");
            self.pool_member = cached_pool.or_else(|_| neutral("asleep"));
            self.asleep_since = Some(Instant::now());
            return;
        }
        self.asleep_since = None;
        let Some(reader) = Handle::open(self.number, GENERIC_READ.0) else {
            self.capacity = fail("no read access (not elevated?)");
            self.pool_member = cached_pool.or_else(|_| fail("no read access (not elevated?)"));
            return;
        };
        self.capacity = capacity(&reader);
        self.pool_member = if matches!(self.capacity, Err(Missing::Neutral(_))) {
            // Leitor sem cartão: não há tabela de partições para ler.
            self.capacity.clone().map(|_| false)
        } else {
            cached_pool
                .or_else(|_| {
                    reader
                        .ioctl(
                            IOCTL_DISK_GET_DRIVE_LAYOUT_EX,
                            None,
                            L_ENTRIES + 128 * P_SIZE,
                        )
                        .map(|l| is_pool_member(&l))
                })
                .or_else(fail)
        };
    }

    /// O disco ainda é o mesmo e está presente. Com handle guardado: ele ainda responde (se
    /// outro disco pegou o número depois de uma remoção, o número abre, mas o handle velho não).
    /// Sem handle guardado (USB): o número ainda abre e é o mesmo modelo (outro disco USB
    /// ligado no mesmo número entre duas leituras é redescoberto, não lido com o nome antigo).
    fn alive(&self) -> bool {
        match &self.handle {
            Some(h) => h.property(PROP_DEVICE).is_ok(),
            None => Handle::open(self.number, 0).is_some_and(|h| self.same_model(&h)),
        }
    }

    /// A handle opened by number still reaches the disk this inventory describes (same
    /// descriptor model; unknown on either side counts as the same).
    fn same_model(&self, h: &Handle) -> bool {
        let mut buf = [0u8; 1024];
        let now = h
            .property_into(PROP_DEVICE, &mut buf)
            .ok()
            .and_then(|n| model_name(&buf[..n]));
        match (&self.desc_model, now) {
            (Some(m), Some(n)) => *m == n,
            _ => true,
        }
    }

    /// Confere se o disco ainda é o mesmo; se não, marca como perdido e fecha o handle guardado.
    pub(super) fn check_alive(&mut self) -> bool {
        if self.alive() {
            true
        } else {
            self.mark_lost();
            false
        }
    }

    /// Runs `f` with the metadata handle (held, or opened now for USB), returning `None` if the
    /// disk cannot be opened or a handle opened now reaches another disk (both mark it lost:
    /// the number may belong to another disk now). The held handle goes back to the inventory
    /// unless the disk is marked lost during `f`.
    pub(super) fn with_handle<R>(&mut self, f: impl FnOnce(&mut Self, &Handle) -> R) -> Option<R> {
        let held = self.handle.take();
        let temp = if held.is_none() {
            Handle::open(self.number, 0).filter(|h| self.same_model(h))
        } else {
            None
        };
        let out = if let Some(meta) = held.as_ref().or(temp.as_ref()) {
            Some(f(self, meta))
        } else {
            self.lost = true;
            None
        };
        self.handle = if self.lost { None } else { held };
        out
    }

    /// Disco que estava em repouso e agora respondeu acordado: relê capacidade e layout com o
    /// handle já aberto (sem esperar o `RETRY_ASLEEP`).
    pub(super) fn reread_if_was_asleep(&mut self, meta: &Handle) {
        if self.asleep_since.is_some() {
            self.read_details(meta);
        }
    }

    fn retry_if_asleep(&mut self) {
        if self
            .asleep_since
            .is_some_and(|t| t.elapsed() >= RETRY_ASLEEP)
            && let Some(meta) = Handle::open(self.number, 0)
        {
            self.read_details(&meta);
        }
    }

    /// Atividade desde a última leitura. Não acorda o disco: os contadores são do driver.
    /// Disco perdido não é reaberto: o mesmo número pode ser outro disco (redescoberta).
    fn activity(&mut self) -> Metric<Activity> {
        if self.lost {
            return fail("disk removed");
        }
        let temp;
        let h = if let Some(h) = &self.handle {
            h
        } else {
            temp = Handle::open(self.number, 0);
            let Some(h) = &temp else {
                self.lost = true;
                return fail("disk not found");
            };
            h
        };
        let mut buf = [0u8; PERF_SIZE];
        let now = match h.ioctl_into(IOCTL_DISK_PERFORMANCE, None, &mut buf) {
            Ok(n) => parse_perf(&buf[..n]),
            Err(e) => {
                if !self.alive() {
                    self.lost = true;
                    self.handle = None;
                }
                return fail(e);
            }
        };
        let Some(now) = now else {
            return fail("response too short");
        };
        match self.last.replace(now) {
            None => fail("waiting for a second sample"),
            Some(prev) => activity(&prev, &now)
                .map(|a| (a, iops(&prev, &now), now.queue))
                .map_or_else(|| fail("counters went backwards (disk reset)"), Ok),
        }
    }
}

/// Capacidade do disco em bytes. `IOCTL_DISK_GET_LENGTH_INFO` primeiro (o que o Task Manager
/// mostra); alguns pendrives e pontes USB recusam esse IOCTL e respondem à geometria
/// (`DiskSize` em +24 de `DISK_GEOMETRY_EX`) ou ao `READ CAPACITY` (`DiskLength` em +24 de
/// `STORAGE_READ_CAPACITY`). Sem mídia (leitor de cartão vazio): estado neutro "empty".
fn capacity(h: &Handle) -> Metric<u64> {
    let mut buf = [0u8; 256];
    let first = match h.ioctl_raw(IOCTL_DISK_GET_LENGTH_INFO, None, &mut buf[..8]) {
        Ok(n) => {
            return u64_at(&buf[..n], 0).map_or_else(|| fail("response too short"), Ok);
        }
        Err(e) => e,
    };
    for code in [
        IOCTL_DISK_GET_DRIVE_GEOMETRY_EX,
        IOCTL_STORAGE_READ_CAPACITY,
    ] {
        if let Ok(n) = h.ioctl_raw(code, None, &mut buf)
            && let Some(v) = u64_at(&buf[..n], 24).filter(|&v| v > 0)
        {
            return Ok(v);
        }
    }
    capacity_failure(first)
}

/// Causa da falha da capacidade: sem mídia é estado neutro.
fn capacity_failure((code, msg): (u32, String)) -> Metric<u64> {
    if code == ERROR_NOT_READY.0 || code == ERROR_NO_MEDIA_IN_DRIVE.0 {
        neutral("empty")
    } else {
        fail(msg)
    }
}

/// Number of the virtual disk that a member of pool `member` belongs to. With every virtual disk
/// (`spaces`: number and pool) in one pool, it is that one and the member's pool is not needed.
/// A pool with several virtual disks answers with the last one.
pub(super) fn space_of(spaces: &[(u32, Metric<PoolId>)], member: &Metric<PoolId>) -> Metric<u32> {
    if one_pool(spaces)
        && let Some((n, _)) = spaces.last()
    {
        return Ok(*n);
    }
    let id = member.as_ref().map_err(Clone::clone)?;
    let owner = spaces.iter().rev().find(|(_, p)| p.as_ref() == Ok(id));
    match owner {
        Some((n, _)) => Ok(*n),
        None if spaces.iter().any(|(_, p)| p.is_err()) => {
            fail("a virtual disk does not report its pool")
        }
        None => neutral("pool without a virtual disk"),
    }
}

/// `true` if there is a single virtual disk, or all of them report the same pool.
fn one_pool(spaces: &[(u32, Metric<PoolId>)]) -> bool {
    match spaces {
        [] => false,
        [_] => true,
        [(_, first), rest @ ..] => first.is_ok() && rest.iter().all(|(_, p)| p == first),
    }
}

/// Todos os discos físicos presentes.
pub(super) fn discover_all() -> Vec<Inventory> {
    let mut disks = Vec::new();
    refresh(&mut disks);
    disks
}

/// Disco perdido sai; se o número voltar a existir, é redescoberto do zero (handle e
/// metadados novos: pode ser outro disco). Discos novos entram.
pub(super) fn refresh(disks: &mut Vec<Inventory>) {
    disks.retain(|d| !d.lost);
    let new: Vec<u32> = (0..64)
        .filter(|n| !disks.iter().any(|d| d.number == *n) && Handle::open(*n, 0).is_some())
        .collect();
    if new.is_empty() {
        return;
    }
    let names = friendly_names();
    disks.extend(
        new.into_iter()
            .filter_map(|n| Inventory::discover(n, &names)),
    );
    disks.sort_by_key(|d| d.number);
}

/// Nome amigável do PnP de cada disco (o que o Task Manager mostra): `(número, nome)`.
/// Pela interface `GUID_DEVINTERFACE_DISK` do SetupAPI; o número vem do
/// `IOCTL_STORAGE_GET_DEVICE_NUMBER` no caminho da interface.
fn friendly_names() -> Vec<(u32, String)> {
    let guid = GUID_DEVINTERFACE_DISK;
    // SAFETY: GUID local; a lista é destruída no fim da função.
    let Ok(set) = (unsafe {
        SetupDiGetClassDevsW(
            Some(&raw const guid),
            PCWSTR::null(),
            None,
            DIGCF_PRESENT | DIGCF_DEVICEINTERFACE,
        )
    }) else {
        return Vec::new();
    };
    // Destrói a lista também em pânico (os coletores rodam sob catch_unwind).
    struct List(HDEVINFO);
    impl Drop for List {
        fn drop(&mut self) {
            // SAFETY: lista criada por SetupDiGetClassDevsW, destruída uma única vez.
            unsafe {
                let _ = SetupDiDestroyDeviceInfoList(self.0);
            }
        }
    }
    let _list = List(set);
    let mut out = Vec::new();
    for i in 0.. {
        let mut iface = SP_DEVICE_INTERFACE_DATA {
            cbSize: size_of::<SP_DEVICE_INTERFACE_DATA>() as u32,
            ..Default::default()
        };
        // SAFETY: lista válida; erro (ERROR_NO_MORE_ITEMS) encerra.
        let r =
            unsafe { SetupDiEnumDeviceInterfaces(set, None, &raw const guid, i, &raw mut iface) };
        if r.is_err() {
            break;
        }
        if let Some(entry) = interface_name(set, &iface) {
            out.push(entry);
        }
    }
    out
}

fn interface_name(set: HDEVINFO, iface: &SP_DEVICE_INTERFACE_DATA) -> Option<(u32, String)> {
    // SP_DEVICE_INTERFACE_DETAIL_DATA_W: cbSize (8 no x64) + caminho UTF-16 a partir do byte 4.
    let mut buf = vec![0u64; 256];
    buf[0] = 8;
    let mut dev = SP_DEVINFO_DATA {
        cbSize: size_of::<SP_DEVINFO_DATA>() as u32,
        ..Default::default()
    };
    // SAFETY: buffer alinhado de 2 KB com cbSize preenchido; tamanho informado em bytes.
    unsafe {
        SetupDiGetDeviceInterfaceDetailW(
            set,
            iface,
            Some(buf.as_mut_ptr().cast()),
            (buf.len() * 8) as u32,
            None,
            Some(&raw mut dev),
        )
    }
    .ok()?;
    // SAFETY: Vec<u64> visto como u16 a partir do byte 4, dentro do buffer (o caminho termina
    // em zero; `from_wide` para no zero ou no fim).
    let path_w =
        unsafe { std::slice::from_raw_parts(buf.as_ptr().cast::<u16>().add(2), buf.len() * 4 - 2) };
    let path = win::from_wide(path_w);
    // STORAGE_DEVICE_NUMBER { DeviceType, DeviceNumber, PartitionNumber }.
    let number = Handle::open_path(&path, 0)?
        .ioctl(IOCTL_STORAGE_GET_DEVICE_NUMBER, None, 12)
        .ok()
        .and_then(|b| u32_at(&b, 4))?;
    let mut name = [0u8; 512];
    // SAFETY: estruturas válidas; buffer local.
    unsafe {
        SetupDiGetDeviceRegistryPropertyW(
            set,
            &raw const dev,
            SPDRP_FRIENDLYNAME,
            None,
            Some(&mut name),
            None,
        )
    }
    .ok()?;
    let wide_name: Vec<u16> = name
        .as_chunks::<2>()
        .0
        .iter()
        .map(|c| u16::from_le_bytes(*c))
        .collect();
    let name = win::from_wide(&wide_name).trim().to_string();
    (!name.is_empty()).then_some((number, name))
}

pub struct DiskCollector {
    disks: Vec<Inventory>,
    letters: Vec<(u32, String)>,
    /// Última redescoberta; `None` força uma na próxima coleta (disco perdido).
    discovered: Option<Instant>,
    system_drive: Option<char>,
    pagefile_drives: Vec<char>,
    /// (letra, (livre, total)) da última leitura e quando foi feita.
    free: Vec<VolumeFree>,
    free_at: Option<Instant>,
}

/// Letra e (livre, total) do volume, ou a causa da falha.
type VolumeFree = (String, Result<(u64, u64), String>);

/// Livre e total de um volume (`X:`) pelo `GetDiskFreeSpaceExW` (espaço livre total, sem a
/// cota do usuário, como o Explorer mostra para o administrador).
fn volume_free(letter: &str) -> Result<(u64, u64), String> {
    use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    let root = wide(&format!(r"{letter}\"));
    let (mut total, mut free) = (0u64, 0u64);
    // SAFETY: caminho terminado em zero; ponteiros para u64 locais.
    unsafe {
        GetDiskFreeSpaceExW(
            PCWSTR(root.as_ptr()),
            None,
            Some(&raw mut total),
            Some(&raw mut free),
        )
    }
    .map_err(|e| format!("GetDiskFreeSpaceExW({letter}): {e}"))?;
    Ok((free, total))
}

/// Soma o espaço dos volumes do disco; a primeira falha aparece (não some calada na soma).
fn sum_free(letters: &[String], cache: &[VolumeFree]) -> Metric<(u64, u64)> {
    let mut sum = (0u64, 0u64);
    let mut any = false;
    for l in letters {
        match cache.iter().find(|(c, _)| c == l).map(|(_, r)| r) {
            Some(Ok((f, t))) => {
                sum = (sum.0.saturating_add(*f), sum.1.saturating_add(*t));
                any = true;
            }
            Some(Err(e)) => return fail(e.clone()),
            None => {}
        }
    }
    if any && sum.1 > 0 {
        Ok(sum)
    } else {
        neutral("no volume")
    }
}

impl DiskCollector {
    pub fn new() -> Self {
        let pagefile_drives = win::reg_multi_sz(PAGEFILES_KEY, "ExistingPageFiles")
            .unwrap_or_default()
            .iter()
            .filter_map(|p| win::drive_letter(p))
            .collect();
        Self {
            disks: discover_all(),
            letters: volume_letters(),
            discovered: Some(Instant::now()),
            system_drive: win::windows_drive(),
            pagefile_drives,
            free: Vec::new(),
            free_at: None,
        }
    }

    /// Discos novos entram, discos que sumiram saem; letras relidas.
    fn rediscover(&mut self) {
        self.discovered = Some(Instant::now());
        refresh(&mut self.disks);
        self.letters = volume_letters();
        // Letras novas (pendrive ligado): o espaço livre entra já na próxima coleta.
        self.free_at = None;
    }

    pub fn read(&mut self) -> Metric<Vec<Disk>> {
        if self.discovered.is_none_or(|t| t.elapsed() >= REDISCOVER) {
            self.rediscover();
        }
        if self.disks.is_empty() {
            return fail("no physical disk could be opened");
        }
        let has = |letters: &[String], c: char| {
            letters
                .iter()
                .any(|l| l.starts_with(c) && l.len() == 2 && l.ends_with(':'))
        };
        if self.free_at.is_none_or(|t| t.elapsed() >= FREE_EVERY) {
            let mut seen: Vec<&str> = Vec::new();
            let mut fresh = Vec::new();
            for (_, l) in &self.letters {
                if !seen.contains(&l.as_str()) {
                    seen.push(l);
                    fresh.push((l.clone(), volume_free(l)));
                }
            }
            self.free = fresh;
            self.free_at = Some(Instant::now());
        }
        let mut out = Vec::with_capacity(self.disks.len());
        for inv in &mut self.disks {
            inv.retry_if_asleep();
            let act = inv.activity();
            // Leu ou gravou: o disco está girando. Capacidade e layout na hora, sem esperar o
            // RETRY_ASLEEP (e sem acordar um disco parado: só depois de tráfego real).
            if inv.asleep_since.is_some()
                && act
                    .as_ref()
                    .is_ok_and(|((_, r, w, _), _, _)| *r > 0.0 || *w > 0.0)
                && let Some(meta) = Handle::open(inv.number, 0)
            {
                inv.read_details(&meta);
            }
            if inv.lost {
                self.discovered = None;
            }
            let letters: Vec<String> = self
                .letters
                .iter()
                .filter(|(n, _)| *n == inv.number)
                .map(|(_, l)| l.clone())
                .collect();
            out.push(Disk {
                number: inv.number,
                model: inv.model.clone(),
                bus: inv.bus.clone(),
                ssd: inv.ssd.clone(),
                capacity: inv.capacity.clone(),
                pool_member: inv.pool_member.clone(),
                system: self.system_drive.is_some_and(|c| has(&letters, c)),
                pagefile: self.pagefile_drives.iter().any(|&c| has(&letters, c)),
                free: sum_free(&letters, &self.free),
                letters,
                active: act.as_ref().map(|a| a.0.0).map_err(Clone::clone),
                read: act.as_ref().map(|a| a.0.1).map_err(Clone::clone),
                write: act.as_ref().map(|a| a.0.2).map_err(Clone::clone),
                response: act.as_ref().map(|a| a.0.3).map_err(Clone::clone),
                iops: act.as_ref().map(|a| a.1).map_err(Clone::clone),
                queue: act.map(|a| a.2),
            });
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subst_letters_are_not_volumes() {
        let devices = [
            ('C', r"\Device\HarddiskVolume3"),
            ('D', r"\Device\HarddiskVolume2"),
            ('W', r"\??\D:\folder"),
            ('X', r"\??\D:"),
        ];
        let devices = devices.map(|(l, t)| (l, t.to_string())).to_vec();
        assert_eq!(own_letters(devices).collect::<String>(), "CD");
    }

    /// Descriptor of a virtual disk as the Storage Spaces driver fills it (130 bytes).
    fn virtual_disk_descriptor(pool: [u8; 16]) -> Vec<u8> {
        let mut d = vec![0u8; 130];
        d[D_BUS] = 16;
        d[D_RAW_LEN] = 94;
        d[D_RAW..D_RAW + 16].copy_from_slice(&pool);
        d[D_RAW + 16..D_RAW + 32].copy_from_slice(&[0xEE; 16]);
        d
    }

    /// Start of the protective partition of a member (`pool` in the order it is written there).
    fn member_header(pool: [u8; 16]) -> Vec<u8> {
        let mut h = vec![0u8; 512];
        h[..8].copy_from_slice(POOL_SIGNATURE);
        h[POOL_GUID..POOL_GUID + 16].copy_from_slice(&pool);
        h
    }

    /// The same GUID, {00112233-4455-6677-8899-aabbccddeeff}, in the two byte orders.
    #[test]
    fn pool_id_matches_between_virtual_disk_and_member() {
        let memory = [
            0x33, 0x22, 0x11, 0x00, 0x55, 0x44, 0x77, 0x66, 0x88, 0x99, 0xAA, 0xBB, 0xCC, 0xDD,
            0xEE, 0xFF,
        ];
        let on_disk = [
            0x00, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xAA, 0xBB, 0xCC, 0xDD,
            0xEE, 0xFF,
        ];
        let space = PoolId::of_virtual_disk(&virtual_disk_descriptor(memory));
        assert_eq!(space, Some(PoolId(memory)));
        assert_eq!(PoolId::of_member(&member_header(on_disk)), space);
        // Nothing to compare: other signature, empty GUID, no bus-specific data.
        assert_eq!(PoolId::of_member(&[0; 512]), None);
        assert_eq!(PoolId::of_member(&member_header([0; 16])), None);
        let mut d = virtual_disk_descriptor(memory);
        d[D_RAW_LEN] = 0;
        assert_eq!(PoolId::of_virtual_disk(&d), None);
    }

    #[test]
    fn members_go_to_the_virtual_disk_of_their_pool() {
        let id = |n| Ok(PoolId([n; 16]));
        let unread = || fail("not read");
        let two = [(9, id(1)), (10, id(2))];
        assert_eq!(space_of(&two, &id(1)), Ok(9));
        assert_eq!(space_of(&two, &id(2)), Ok(10));
        assert_eq!(
            space_of(&two, &id(3)),
            neutral("pool without a virtual disk")
        );
        assert_eq!(space_of(&two, &neutral("asleep")), neutral("asleep"));
        // One pool: the member does not have to be read.
        assert_eq!(space_of(&[(8, unread())], &unread()), Ok(8));
        assert_eq!(space_of(&[(8, id(1)), (9, id(1))], &unread()), Ok(9));
        assert!(matches!(
            space_of(&[(8, unread()), (9, unread())], &id(1)),
            Err(Missing::Fail(_))
        ));
    }

    #[test]
    fn physical_drive_path_matches_format() {
        for n in [0, 7, 10, 63, 1234, u32::MAX] {
            let p = physical_drive_path(n);
            let expected = wide(&format!(r"\\.\PhysicalDrive{n}"));
            assert_eq!(&p[..expected.len()], &expected[..], "{n}");
            assert!(p[expected.len()..].iter().all(|&c| c == 0));
        }
    }

    #[test]
    fn fuzz_layout_descritor_e_extensoes() {
        let mut l = vec![0u8; L_ENTRIES + 2 * P_SIZE];
        l[L_STYLE..L_STYLE + 4].copy_from_slice(&STYLE_GPT.to_le_bytes());
        l[L_COUNT..L_COUNT + 4].copy_from_slice(&2u32.to_le_bytes());
        let t = L_ENTRIES + P_SIZE + P_GPT_TYPE;
        l[t..t + 16].copy_from_slice(&SPACES_PROTECTIVE);
        let mut d = vec![0u8; 64];
        d[D_VENDOR_OFF..D_VENDOR_OFF + 4].copy_from_slice(&40u32.to_le_bytes());
        d[D_PRODUCT_OFF..D_PRODUCT_OFF + 4].copy_from_slice(&48u32.to_le_bytes());
        d[40..43].copy_from_slice(b"WDC");
        d[48..54].copy_from_slice(b"WD80EF");
        let mut x = vec![0u8; X_ENTRIES + 3 * X_SIZE];
        x[X_COUNT..X_COUNT + 4].copy_from_slice(&3u32.to_le_bytes());
        for (i, n) in [5u32, 1, 5].iter().enumerate() {
            let o = X_ENTRIES + i * X_SIZE;
            x[o..o + 4].copy_from_slice(&n.to_le_bytes());
        }
        let v = virtual_disk_descriptor([7; 16]);
        let m = member_header([7; 16]);
        crate::fuzz::run("disco", &[l, d, x, v, m], 4096, |_, b| {
            let _ = is_pool_member(b);
            let _ = PoolId::of_virtual_disk(b);
            let _ = PoolId::of_member(b);
            let _ = model_name(b);
            let disks = parse_extents(b);
            assert!(disks.len() <= MAX_EXTENTS);
            assert!(disks.windows(2).all(|w| w[0] < w[1]));
        });
    }

    /// Duas amostras quaisquer do `IOCTL_DISK_PERFORMANCE` (contadores que voltam, valores no
    /// limite do u64): a atividade sai finita e dentro das faixas, ou `None`.
    #[test]
    fn fuzz_atividade_entre_amostras() {
        let mut p = vec![0u8; PERF_SIZE];
        // Todos os contadores preenchidos (com transferências: a divisão da resposta média é
        // exercitada).
        for (o, v) in [
            (P_BYTES_READ, 1u64 << 30),
            (P_BYTES_WRITTEN, 1 << 28),
            (P_READ_TIME, 4_000_000),
            (P_WRITE_TIME, 2_000_000),
            (P_IDLE_TIME, 9_000_000),
        ] {
            p[o..o + 8].copy_from_slice(&v.to_le_bytes());
        }
        p[P_READ_COUNT..P_READ_COUNT + 4].copy_from_slice(&1200u32.to_le_bytes());
        p[P_WRITE_COUNT..P_WRITE_COUNT + 4].copy_from_slice(&300u32.to_le_bytes());
        p[P_QUERY_TIME..P_QUERY_TIME + 8].copy_from_slice(&10_000_000u64.to_le_bytes());
        crate::fuzz::run("atividade", &[p.clone()], 2 * PERF_SIZE, |r, b| {
            let Some(a) = parse_perf(b) else { return };
            let mut c = p.clone();
            for _ in 0..=r.below(6) {
                crate::fuzz::mutate(r, &mut c);
            }
            c.resize(PERF_SIZE, 0);
            let c = parse_perf(&c).expect("amostra completa");
            for (prev, now) in [(&a, &c), (&c, &a)] {
                if let Some((active, read, write, resp)) = activity(prev, now) {
                    assert!((0.0..=100.0).contains(&active));
                    assert!(read.is_finite() && read >= 0.0);
                    assert!(write.is_finite() && write >= 0.0);
                    assert!(resp.is_finite() && resp >= 0.0);
                }
            }
        });
    }

    #[test]
    fn contagem_de_particoes_corrompida_nao_trava() {
        let mut l = vec![0u8; L_ENTRIES + P_SIZE];
        l[L_STYLE..L_STYLE + 4].copy_from_slice(&STYLE_GPT.to_le_bytes());
        l[L_COUNT..L_COUNT + 4].copy_from_slice(&u32::MAX.to_le_bytes());
        let t = std::time::Instant::now();
        assert!(!is_pool_member(&l));
        assert!(t.elapsed() < std::time::Duration::from_millis(50));
    }

    /// Carga conhecida: 256 MB gravados sem cache (`FILE_FLAG_NO_BUFFERING` +
    /// `WRITE_THROUGH`) na pasta temporária; o disco dela mostra pelo menos isso de escrita.
    #[test]
    #[ignore = "mede carga real de disco: rodar sozinho (--test-threads=1)"]
    fn escrita_conhecida_no_disco() {
        use std::io::Write;
        use std::os::windows::fs::OpenOptionsExt;
        const MB: usize = 1 << 20;
        let dir = std::env::temp_dir();
        let letter =
            crate::win::drive_letter(&dir.to_string_lossy()).expect("letra da pasta temporária");
        let mut c = DiskCollector::new();
        c.read().expect("1ª leitura");
        let t0 = std::time::Instant::now();
        let path = dir.join(format!("wintop_disk_{}.bin", std::process::id()));
        {
            // Buffer alinhado a 4 KiB (exigência do NO_BUFFERING).
            let raw = vec![7u8; MB + 4096];
            let off = raw.as_ptr().align_offset(4096);
            let block = &raw[off..off + MB];
            let mut f = std::fs::OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(true)
                .custom_flags(0x2000_0000 | 0x8000_0000) // NO_BUFFERING | WRITE_THROUGH
                .open(&path)
                .expect("arquivo sem cache");
            for _ in 0..256 {
                f.write_all(block).expect("gravação");
            }
        }
        let list = c.read().expect("2ª leitura");
        let secs = t0.elapsed().as_secs_f64();
        let _ = std::fs::remove_file(&path);
        let d = list
            .iter()
            .find(|d| d.letters.iter().any(|l| l.starts_with(letter)))
            .expect("disco da pasta temporária");
        let written = d.write.clone().expect("escrita") * secs / MB as f64;
        println!(
            "disco {} ({letter}:): ~{written:.0} MB gravados em {secs:.2} s",
            d.number
        );
        assert!(written >= 250.0, "{written} MB");
        assert!(d.active.clone().expect("atividade") > 0.0);
    }

    fn perf(read: u64, idle: u64, reads: u32, time: u64, query: u64) -> Vec<u8> {
        let mut b = vec![0u8; PERF_SIZE];
        b[P_BYTES_READ..P_BYTES_READ + 8].copy_from_slice(&read.to_le_bytes());
        b[P_READ_TIME..P_READ_TIME + 8].copy_from_slice(&time.to_le_bytes());
        b[P_IDLE_TIME..P_IDLE_TIME + 8].copy_from_slice(&idle.to_le_bytes());
        b[P_READ_COUNT..P_READ_COUNT + 4].copy_from_slice(&reads.to_le_bytes());
        b[P_QUERY_TIME..P_QUERY_TIME + 8].copy_from_slice(&query.to_le_bytes());
        b
    }

    #[test]
    fn atividade_igual_ao_pdh() {
        // 1 s (1e7 × 100 ns), 0,75 s ocioso, 4 MB lidos em 8 leituras de 2 ms cada.
        let a = parse_perf(&perf(0, 0, u32::MAX - 3, 0, 0)).expect("amostra");
        let b = parse_perf(&perf(4 << 20, 7_500_000, 4, 160_000, 10_000_000)).expect("amostra");
        let (active, read, write, resp) = activity(&a, &b).expect("atividade");
        assert!((active - 25.0).abs() < 1e-9);
        assert!((read - f64::from(4u32 << 20)).abs() < 1e-6);
        assert!(write.abs() < 1e-9);
        assert!((resp - 0.002).abs() < 1e-12, "{resp}");
        // Contador voltou: sem atividade; mesmo instante: sem atividade.
        assert_eq!(activity(&b, &a), None);
        assert_eq!(activity(&b, &b), None);
        assert_eq!(parse_perf(&[0u8; 40]), None);
    }

    #[test]
    fn extensoes_do_volume() {
        let mut b = vec![0u8; X_ENTRIES + 3 * X_SIZE];
        b[X_COUNT..X_COUNT + 4].copy_from_slice(&3u32.to_le_bytes());
        for (i, d) in [5u32, 2, 5].iter().enumerate() {
            let o = X_ENTRIES + i * X_SIZE;
            b[o..o + 4].copy_from_slice(&d.to_le_bytes());
        }
        assert_eq!(parse_extents(&b), vec![2, 5]);
        b[X_COUNT..X_COUNT + 4].copy_from_slice(&1000u32.to_le_bytes());
        assert_eq!(parse_extents(&b), vec![2, 5]);
    }

    #[test]
    fn membro_de_pool_pela_particao_gpt() {
        let mut l = vec![0u8; L_ENTRIES + 2 * P_SIZE];
        l[L_STYLE..L_STYLE + 4].copy_from_slice(&STYLE_GPT.to_le_bytes());
        l[L_COUNT..L_COUNT + 4].copy_from_slice(&2u32.to_le_bytes());
        assert!(!is_pool_member(&l));
        let t = L_ENTRIES + P_SIZE + P_GPT_TYPE;
        l[t..t + 16].copy_from_slice(&SPACES_PROTECTIVE);
        let start = L_ENTRIES + P_SIZE + P_START;
        l[start..start + 8].copy_from_slice(&135_266_304u64.to_le_bytes());
        assert!(is_pool_member(&l));
        assert_eq!(pool_partition(&l), Some(135_266_304));
    }

    /// Os IOCTLs de reserva da capacidade (pendrives que recusam `IOCTL_DISK_GET_LENGTH_INFO`)
    /// dão o mesmo valor que ele em todo disco que responde aos três (`DiskSize` em +24 da
    /// geometria e `DiskLength` em +24 do `READ CAPACITY`). Elevado:
    /// `cargo test capacidade_pelas_reservas -- --ignored --nocapture`.
    #[test]
    #[ignore = "hardware: discos físicos e terminal elevado"]
    fn capacidade_pelas_reservas() {
        let mut checked = 0;
        for n in 0..16 {
            let Some(h) = Handle::open(n, GENERIC_READ.0) else {
                continue;
            };
            let mut buf = [0u8; 256];
            let Ok(len) = h.ioctl_raw(IOCTL_DISK_GET_LENGTH_INFO, None, &mut buf[..8]) else {
                continue;
            };
            let main = u64_at(&buf[..len], 0).expect("tamanho");
            for (name, code) in [
                ("GEOMETRY_EX", IOCTL_DISK_GET_DRIVE_GEOMETRY_EX),
                ("READ_CAPACITY", IOCTL_STORAGE_READ_CAPACITY),
            ] {
                let mut b = [0u8; 256];
                match h.ioctl_raw(code, None, &mut b) {
                    Ok(k) => {
                        let v = u64_at(&b[..k], 24).expect("resposta curta");
                        println!("disco {n}: {name} = {v} (LENGTH_INFO = {main})");
                        assert_eq!(v, main, "disco {n} {name}");
                        checked += 1;
                    }
                    Err((c, e)) => println!("disco {n}: {name} recusado (0x{c:X}: {e})"),
                }
            }
            assert!(capacity(&h) == Ok(main));
        }
        assert!(checked > 0, "nenhum disco respondeu aos IOCTLs de reserva");
    }

    #[test]
    fn modelo_sem_repetir_fabricante() {
        let mut d = vec![0u8; 64];
        d[D_VENDOR_OFF..D_VENDOR_OFF + 4].copy_from_slice(&40u32.to_le_bytes());
        d[D_PRODUCT_OFF..D_PRODUCT_OFF + 4].copy_from_slice(&48u32.to_le_bytes());
        d[40..44].copy_from_slice(b"WDC\0");
        d[48..56].copy_from_slice(b"WDC X1  ");
        assert_eq!(model_name(&d).as_deref(), Some("WDC X1"));
        d[48..56].copy_from_slice(b"X2\0\0\0\0\0\0");
        assert_eq!(model_name(&d).as_deref(), Some("WDC X2"));
    }

    /// Compara com o PDH na mesma janela. Rodar elevado, com carga no disco do sistema:
    /// `winsat disk -seq -read -drive c` em outro terminal.
    /// Sem o handle guardado (como um disco USB), todo disco real continua "vivo": o modelo
    /// comparado é o do descritor, não o nome do PnP (que tem outro texto, ex.: "USB Device").
    #[test]
    #[ignore = "hardware: abre os discos físicos (terminal elevado)"]
    fn disco_sem_handle_continua_vivo() {
        let mut all = discover_all();
        assert!(!all.is_empty(), "nenhum disco");
        for d in &mut all {
            d.handle = None;
            assert!(
                d.alive(),
                "disco {} ({:?}) dado como removido",
                d.number,
                d.model
            );
        }
    }

    #[test]
    #[ignore = "hardware: compara com o PDH sob carga (terminal elevado)"]
    fn compara_com_pdh() {
        use crate::pdh::Query;
        let c = win::windows_drive().expect("unidade do Windows");
        let n = volume_letters()
            .into_iter()
            .find(|(_, l)| l.starts_with(c))
            .expect("disco do sistema")
            .0;
        let q = Query::open();
        let names = [
            "% Idle Time",
            "Disk Read Bytes/sec",
            "Disk Write Bytes/sec",
            "Avg. Disk sec/Transfer",
        ];
        let slots: Vec<_> = names
            .iter()
            .map(|c| q.add(&format!(r"\PhysicalDisk(*)\{c}")))
            .collect();
        let h = Handle::open(n, 0).expect("disco");
        let sample = || {
            parse_perf(
                &h.ioctl(IOCTL_DISK_PERFORMANCE, None, PERF_SIZE)
                    .expect("IOCTL"),
            )
            .expect("amostra")
        };
        for _ in 0..5 {
            let a = sample();
            q.collect().expect("coleta");
            std::thread::sleep(Duration::from_secs(1));
            let b = sample();
            q.collect().expect("coleta");
            let ours = activity(&a, &b).expect("atividade");
            let pdh: Vec<f64> = slots
                .iter()
                .map(|s| {
                    q.array(s)
                        .expect("PDH")
                        .into_iter()
                        .find(|(name, _)| name.split_whitespace().next() == Some(&n.to_string()))
                        .expect("instância")
                        .1
                })
                .collect();
            println!(
                "IOCTL: ativo {:6.2}% leit {:12.0} escr {:12.0} resp {:.6} s | PDH: ativo {:6.2}% leit {:12.0} escr {:12.0} resp {:.6} s",
                ours.0,
                ours.1,
                ours.2,
                ours.3,
                100.0 - pdh[0],
                pdh[1],
                pdh[2],
                pdh[3]
            );
        }
    }
}
