//! Telemetria de GPUs AMD via ADLX (`amdadlx64.dll`, SDK oficial moderno) complementada pelo
//! ADL2 (`atiadlxx.dll`, `ADL2_New_QueryPMLogData_Get`) para sensores que o ADLX ainda não
//! expõe (clock de vídeo VCN, motivos de throttling, atividade do controlador de memória e
//! fallback de fan).
//!
//! Ambas as DLLs são carregadas de `System32` por caminho absoluto com
//! `LOAD_LIBRARY_SEARCH_SYSTEM32` (mesma política da `nvml.dll`). Só é inicializado quando o
//! DXGI encontra uma GPU AMD (`0x1002`), sem custo em máquinas sem AMD.

use std::ffi::{CStr, c_char, c_void};
use std::path::Path;

use windows::Win32::Devices::DeviceAndDriverInstallation::{
    CM_Get_DevNode_PropertyW, CM_LOCATE_DEVNODE_NORMAL, CM_Locate_DevNodeW, CR_SUCCESS,
};
use windows::Win32::Foundation::{FreeLibrary, HMODULE};
use windows::Win32::System::LibraryLoader::{
    GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
};
use windows::Win32::System::Memory::{GetProcessHeap, HEAP_ZERO_MEMORY, HeapAlloc};
use windows::core::{GUID, PCSTR, PCWSTR, w};

use crate::model::{Fan, Gpu, Metric, fail, neutral};
use crate::win;

pub const AMD_VENDOR: u32 = 0x1002;
const NOT_REPORTED: &str = "not reported by AMD driver";
const NOT_APPLICABLE: &str = "not applicable (AMD)";
const INTEGRATED_NO_FAN: &str = "integrated GPU (no dedicated fan)";

/// DLL carregada de `System32`; `FreeLibrary` no Drop (declarada por último nas structs que
/// guardam handles/ponteiros dela).
struct Library(HMODULE);

impl Library {
    fn load_system32(dll_name: &str) -> Result<Self, String> {
        let dir = win::system_dir().ok_or("GetSystemDirectoryW failed")?;
        let path = dir.join(dll_name);
        Self::load_path(&path)
    }

    fn load_path(path: &Path) -> Result<Self, String> {
        let w = win::wide(&path.to_string_lossy());
        #[expect(
            clippy::disallowed_methods,
            reason = "DLL oficial do driver AMD carregada de System32 por caminho absoluto"
        )]
        // SAFETY: caminho absoluto terminado em zero; busca restrita a System32.
        let h = unsafe { LoadLibraryExW(PCWSTR(w.as_ptr()), None, LOAD_LIBRARY_SEARCH_SYSTEM32) }
            .map_err(|e| format!("{}: {e}", path.display()))?;
        Ok(Self(h))
    }

    fn symbol(&self, name: &CStr) -> Result<unsafe extern "system" fn() -> isize, String> {
        // SAFETY: `self.0` é um módulo válido carregado por `LoadLibraryExW`; `name` é estática.
        unsafe { GetProcAddress(self.0, PCSTR(name.as_ptr().cast())) }
            .ok_or_else(|| format!("missing symbol {name:?}"))
    }
}

impl Drop for Library {
    fn drop(&mut self) {
        // SAFETY: módulo carregado por `LoadLibraryExW`; todos os objetos dele já foram soltos.
        unsafe {
            let _ = FreeLibrary(self.0);
        }
    }
}

// --- ADLX (amdadlx64.dll) ---

const ADLX_OK: i32 = 0;
const ADLX_GPUTYPE_INTEGRATED: i32 = 1;

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct AdlxLuid {
    low: u32,
    high: i32,
}

type FnAdlxQueryFullVersion = unsafe extern "C" fn(*mut u64) -> i32;
type FnAdlxInitialize = unsafe extern "C" fn(u64, *mut *mut c_void) -> i32;
type FnAdlxTerminate = unsafe extern "C" fn() -> i32;

type VtRelease = unsafe extern "system" fn(*mut c_void) -> i64;
type VtQueryInterface = unsafe extern "system" fn(*mut c_void, *const u16, *mut *mut c_void) -> i32;
type VtGetPtr = unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> i32;
type VtSize = unsafe extern "system" fn(*mut c_void) -> u32;
type VtAt = unsafe extern "system" fn(*mut c_void, u32, *mut *mut c_void) -> i32;
type VtGetStr = unsafe extern "system" fn(*mut c_void, *mut *const c_char) -> i32;
type VtGetU32 = unsafe extern "system" fn(*mut c_void, *mut u32) -> i32;
type VtGetI32 = unsafe extern "system" fn(*mut c_void, *mut i32) -> i32;
type VtGetF64 = unsafe extern "system" fn(*mut c_void, *mut f64) -> i32;
type VtGetBool = unsafe extern "system" fn(*mut c_void, *mut u8) -> i32;
type VtGetRange = unsafe extern "system" fn(*mut c_void, *mut i32, *mut i32) -> i32;
type VtGetBios = unsafe extern "system" fn(
    *mut c_void,
    *mut *const c_char,
    *mut *const c_char,
    *mut *const c_char,
) -> i32;
type VtGetLuid = unsafe extern "system" fn(*mut c_void, *mut AdlxLuid) -> i32;
type VtGpuPtr = unsafe extern "system" fn(*mut c_void, *mut c_void, *mut *mut c_void) -> i32;

/// Lê o ponteiro de função `idx` da vtable C de um objeto ADLX.
///
/// # Safety
/// `obj` deve ser um ponteiro válido para uma interface ADLX viva cujo primeiro campo é o
/// ponteiro da vtable com pelo menos `idx + 1` entradas, e `T` deve casar exatamente com a
/// assinatura do método naquela posição.
unsafe fn vt<T: Copy>(obj: *mut c_void, idx: usize) -> T {
    // SAFETY: pré-condição da função; o 1º ponteiro de todo objeto ADLX é a sua vtable.
    unsafe {
        let vtbl = *(obj as *const *const usize);
        let slot = *vtbl.add(idx);
        std::mem::transmute_copy::<usize, T>(&slot)
    }
}

/// Ponteiro ADLX com `Release` automático no Drop.
struct AdlxPtr(*mut c_void);

impl AdlxPtr {
    fn as_ptr(&self) -> *mut c_void {
        self.0
    }

    fn query_interface(&self, iid: PCWSTR) -> Option<Self> {
        let mut out: *mut c_void = std::ptr::null_mut();
        // SAFETY: `self.0` é uma interface ADLX válida (índice 2 = QueryInterface); `iid` is a
        // static NUL-terminated string from `w!`.
        let r = unsafe { vt::<VtQueryInterface>(self.0, 2)(self.0, iid.as_ptr(), &raw mut out) };
        (r == ADLX_OK && !out.is_null()).then_some(Self(out))
    }
}

impl Drop for AdlxPtr {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: `self.0` é uma interface ADLX viva (índice 1 = Release).
            unsafe {
                let _ = vt::<VtRelease>(self.0, 1)(self.0);
            }
        }
    }
}

/// Guarda que chama `ADLXTerminate` no Drop (depois de soltar todas as interfaces ADLX e antes
/// de `FreeLibrary`).
struct AdlxTerm(FnAdlxTerminate);

impl Drop for AdlxTerm {
    fn drop(&mut self) {
        // SAFETY: `ADLXInitialize` teve sucesso e todas as interfaces já foram soltas.
        unsafe {
            let _ = (self.0)();
        }
    }
}

fn cstr_opt(p: *const c_char) -> Option<String> {
    if p.is_null() {
        return None;
    }
    // SAFETY: ponteiro retornado por ADLX apontando para string C válida durante a vida da interface.
    let s = unsafe { CStr::from_ptr(p) }
        .to_string_lossy()
        .trim()
        .to_string();
    (!s.is_empty()).then_some(s)
}

fn adlx_get_str(obj: *mut c_void, idx: usize) -> Option<String> {
    let mut p: *const c_char = std::ptr::null();
    // SAFETY: `obj` é interface ADLX válida; `idx` retorna `const char*`.
    let r = unsafe { vt::<VtGetStr>(obj, idx)(obj, &raw mut p) };
    (r == ADLX_OK).then(|| cstr_opt(p)).flatten()
}

fn adlx_get_i32(obj: *mut c_void, idx: usize) -> Option<i32> {
    let mut v = 0i32;
    // SAFETY: `obj` é interface ADLX válida; `idx` escreve um `i32`.
    let r = unsafe { vt::<VtGetI32>(obj, idx)(obj, &raw mut v) };
    (r == ADLX_OK).then_some(v)
}

fn adlx_get_u32(obj: *mut c_void, idx: usize) -> Option<u32> {
    let mut v = 0u32;
    // SAFETY: `obj` é interface ADLX válida; `idx` escreve um `u32`.
    let r = unsafe { vt::<VtGetU32>(obj, idx)(obj, &raw mut v) };
    (r == ADLX_OK).then_some(v)
}

fn adlx_get_f64(obj: *mut c_void, idx: usize) -> Option<f64> {
    let mut v = 0.0f64;
    // SAFETY: `obj` é interface ADLX válida; `idx` escreve um `f64`.
    let r = unsafe { vt::<VtGetF64>(obj, idx)(obj, &raw mut v) };
    (r == ADLX_OK && v.is_finite()).then_some(v)
}

fn adlx_get_bool(obj: *mut c_void, idx: usize) -> bool {
    let mut v = 0u8;
    // SAFETY: `obj` é interface ADLX válida; `idx` escreve um `adlx_bool` (u8).
    let r = unsafe { vt::<VtGetBool>(obj, idx)(obj, &raw mut v) };
    r == ADLX_OK && v != 0
}

fn adlx_get_max(obj: *mut c_void, idx: usize) -> u32 {
    let (mut lo, mut hi) = (0i32, 0i32);
    // SAFETY: `obj` é `IADLXGPUMetricsSupport` válido; `idx` escreve `(min, max)`.
    let r = unsafe { vt::<VtGetRange>(obj, idx)(obj, &raw mut lo, &raw mut hi) };
    if r == ADLX_OK && hi > 0 { hi as u32 } else { 0 }
}

/// `ADLX_PCI_BUS_TYPE` (`3 = PCIE`, `4 = PCIE_2_0`, ..., `7 = PCIE_5_0`) → geração PCIe.
fn pcie_gen_from_adlx_bus(bus_type: i32) -> Option<u32> {
    match bus_type {
        3 => Some(1),
        4 => Some(2),
        5 => Some(3),
        6 => Some(4),
        7 => Some(5),
        _ => None,
    }
}

/// Uma GPU enumerada no ADLX com suas capacidades estáticas e limites.
struct AdlxGpu {
    gpu: AdlxPtr,
    luid: Option<(i32, u32)>,
    vendor: u32,
    device: u32,
    subsys: Option<u32>,
    pnp: Option<String>,
    name: Option<String>,
    driver: Option<String>,
    vbios: Option<String>,
    integrated: bool,
    pcie_link: Option<(u32, u32)>,
    max_gfx_mhz: u32,
    max_vram_mhz: u32,
    power_limit_w: f64,
    has_tbp: bool,
    has_power: bool,
    has_fan_rpm: bool,
    has_fan_duty: bool,
}

struct Adlx {
    /// Ordem de Drop: `gpus` -> `perf` -> `_term` -> `_lib` (interfaces antes de `ADLXTerminate`,
    /// que roda antes de `FreeLibrary`).
    gpus: Vec<AdlxGpu>,
    perf: AdlxPtr,
    _term: AdlxTerm,
    _lib: Library,
}

impl Adlx {
    fn open() -> Result<Self, String> {
        let lib = Library::load_system32("amdadlx64.dll")?;
        type Raw = unsafe extern "system" fn() -> isize;
        // SAFETY: assinaturas oficiais do ADLX SDK (`ADLX.h`).
        let (query_ver, init, terminate) = unsafe {
            (
                std::mem::transmute::<Raw, FnAdlxQueryFullVersion>(
                    lib.symbol(c"ADLXQueryFullVersion")?,
                ),
                std::mem::transmute::<Raw, FnAdlxInitialize>(lib.symbol(c"ADLXInitialize")?),
                std::mem::transmute::<Raw, FnAdlxTerminate>(lib.symbol(c"ADLXTerminate")?),
            )
        };
        let mut full_ver = 0u64;
        // SAFETY: ponteiro local válido.
        let rv = unsafe { query_ver(&raw mut full_ver) };
        if rv != ADLX_OK {
            return Err(format!("ADLXQueryFullVersion: {rv}"));
        }
        let mut sys: *mut c_void = std::ptr::null_mut();
        // SAFETY: ponteiro local válido; `full_ver` obtido da própria DLL.
        let ri = unsafe { init(full_ver, &raw mut sys) };
        if ri != ADLX_OK || sys.is_null() {
            return Err(format!("ADLXInitialize: {ri}"));
        }
        // A partir daqui `ADLXTerminate` sempre roda no Drop (inclusive nos `?` abaixo).
        let term = AdlxTerm(terminate);

        let mut perf_raw: *mut c_void = std::ptr::null_mut();
        // SAFETY: `sys` é `IADLXSystem` válido (índice 9 = GetPerformanceMonitoringServices).
        let rp = unsafe { vt::<VtGetPtr>(sys, 9)(sys, &raw mut perf_raw) };
        if rp != ADLX_OK || perf_raw.is_null() {
            return Err(format!("ADLX GetPerformanceMonitoringServices: {rp}"));
        }
        let perf = AdlxPtr(perf_raw);

        let mut list_raw: *mut c_void = std::ptr::null_mut();
        // SAFETY: `sys` é `IADLXSystem` válido (índice 1 = GetGPUs).
        let rg = unsafe { vt::<VtGetPtr>(sys, 1)(sys, &raw mut list_raw) };
        if rg != ADLX_OK || list_raw.is_null() {
            return Err(format!("ADLX GetGPUs: {rg}"));
        }
        let list = AdlxPtr(list_raw);
        // SAFETY: `list` é `IADLXGPUList` válido (índice 3 = Size).
        let count = unsafe { vt::<VtSize>(list.as_ptr(), 3)(list.as_ptr()) };

        let mut gpus = Vec::with_capacity(count as usize);
        for i in 0..count {
            let mut gpu_raw: *mut c_void = std::ptr::null_mut();
            // SAFETY: `list` é `IADLXGPUList` válido (índice 11 = At_GPUList).
            let ra = unsafe { vt::<VtAt>(list.as_ptr(), 11)(list.as_ptr(), i, &raw mut gpu_raw) };
            if ra != ADLX_OK || gpu_raw.is_null() {
                continue;
            }
            let gpu = AdlxPtr(gpu_raw);
            gpus.push(Self::inspect_gpu(perf.as_ptr(), gpu));
        }
        drop(list);

        Ok(Self {
            gpus,
            perf,
            _term: term,
            _lib: lib,
        })
    }

    fn inspect_gpu(perf: *mut c_void, gpu: AdlxPtr) -> AdlxGpu {
        let p = gpu.as_ptr();
        let name = adlx_get_str(p, 7);
        let pnp = adlx_get_str(p, 9);
        let vendor = adlx_get_str(p, 3)
            .and_then(|s| parse_hex_u32(&s))
            .unwrap_or(AMD_VENDOR);
        let device = adlx_get_str(p, 14)
            .and_then(|s| parse_hex_u32(&s))
            .unwrap_or(0);
        let subsys_dev = adlx_get_str(p, 16).and_then(|s| parse_hex_u32(&s));
        let subsys_ven = adlx_get_str(p, 17).and_then(|s| parse_hex_u32(&s));
        let subsys = match (subsys_dev, subsys_ven) {
            (Some(d), Some(v)) => Some((d << 16) | (v & 0xFFFF)),
            _ => pnp.as_deref().and_then(parse_pnp_pci).and_then(|x| x.2),
        };
        let integrated = adlx_get_i32(p, 5) == Some(ADLX_GPUTYPE_INTEGRATED);

        // VBIOS: BIOSInfo(part, version, date) -> índice 13.
        let (mut part, mut ver, mut date) = (
            std::ptr::null::<c_char>(),
            std::ptr::null::<c_char>(),
            std::ptr::null::<c_char>(),
        );
        // SAFETY: `p` é `IADLXGPU` válido (índice 13 = BIOSInfo).
        let vbios =
            if unsafe { vt::<VtGetBios>(p, 13)(p, &raw mut part, &raw mut ver, &raw mut date) }
                == ADLX_OK
            {
                cstr_opt(ver).or_else(|| cstr_opt(part))
            } else {
                None
            };

        // IADLXGPU2: LUID exato, versão do driver WDDM e link PCIe; fallback para IADLXGPU1.
        let mut luid = None;
        let mut driver = None;
        let mut pcie_link = None;
        if let Some(gpu2) = gpu.query_interface(w!("IADLXGPU2")) {
            let p2 = gpu2.as_ptr();
            let mut raw_luid = AdlxLuid::default();
            // SAFETY: `p2` é `IADLXGPU2` válido (índice 34 = LUID).
            if unsafe { vt::<VtGetLuid>(p2, 34)(p2, &raw mut raw_luid) } == ADLX_OK {
                luid = Some((raw_luid.high, raw_luid.low));
            }
            driver = adlx_get_str(p2, 33);
            if let (Some(gen_), Some(w)) = (
                adlx_get_i32(p2, 19).and_then(pcie_gen_from_adlx_bus),
                adlx_get_u32(p2, 20).filter(|&w| w > 0),
            ) {
                pcie_link = Some((gen_, w));
            }
        } else if let Some(gpu1) = gpu.query_interface(w!("IADLXGPU1")) {
            let p1 = gpu1.as_ptr();
            if let (Some(gen_), Some(w)) = (
                adlx_get_i32(p1, 19).and_then(pcie_gen_from_adlx_bus),
                adlx_get_u32(p1, 20).filter(|&w| w > 0),
            ) {
                pcie_link = Some((gen_, w));
            }
        }
        // Em APUs integradas o ADLX devolve PCIBusLaneWidth = 0: lê o link real pelo PnP.
        if pcie_link.is_none()
            && let Some(ref pnp_str) = pnp
        {
            pcie_link = pnp_pcie_link(pnp_str);
        }

        // Capacidades e limites (clocks máximos, limite de potência, suporte a fan/TBP).
        let (mut max_gfx_mhz, mut max_vram_mhz, mut power_limit_w) = (0u32, 0u32, 0.0f64);
        let (mut has_tbp, mut has_power, mut has_fan_rpm, mut has_fan_duty) =
            (false, false, false, false);
        let mut sup_raw: *mut c_void = std::ptr::null_mut();
        // SAFETY: `perf` e `p` são interfaces ADLX válidas (índice 21 = GetSupportedGPUMetrics).
        if unsafe { vt::<VtGpuPtr>(perf, 21)(perf, p, &raw mut sup_raw) } == ADLX_OK
            && !sup_raw.is_null()
        {
            let sup = AdlxPtr(sup_raw);
            let sp = sup.as_ptr();
            has_power = adlx_get_bool(sp, 8);
            has_tbp = adlx_get_bool(sp, 9);
            has_fan_rpm = adlx_get_bool(sp, 10);
            max_gfx_mhz = adlx_get_max(sp, 14);
            max_vram_mhz = adlx_get_max(sp, 15);
            let pwr_max = if has_tbp {
                adlx_get_max(sp, 22)
            } else {
                adlx_get_max(sp, 18)
            };
            power_limit_w = f64::from(pwr_max);
            if let Some(sup3) = sup.query_interface(w!("IADLXGPUMetricsSupport3")) {
                has_fan_duty = adlx_get_bool(sup3.as_ptr(), 33);
            }
        }

        AdlxGpu {
            gpu,
            luid,
            vendor,
            device,
            subsys,
            pnp,
            name,
            driver,
            vbios,
            integrated,
            pcie_link,
            max_gfx_mhz,
            max_vram_mhz,
            power_limit_w,
            has_tbp,
            has_power,
            has_fan_rpm,
            has_fan_duty,
        }
    }

    fn read_metrics(&self, gpu: &AdlxGpu) -> Result<AdlxSample, String> {
        let mut m_raw: *mut c_void = std::ptr::null_mut();
        // SAFETY: `self.perf` e `gpu.gpu` são interfaces ADLX válidas (índice 18 = GetCurrentGPUMetrics).
        let r = unsafe {
            vt::<VtGpuPtr>(self.perf.as_ptr(), 18)(
                self.perf.as_ptr(),
                gpu.gpu.as_ptr(),
                &raw mut m_raw,
            )
        };
        if r != ADLX_OK || m_raw.is_null() {
            return Err(format!("ADLX GetCurrentGPUMetrics: {r}"));
        }
        let m = AdlxPtr(m_raw);
        let mp = m.as_ptr();
        let usage = adlx_get_f64(mp, 4).map(|v| v.clamp(0.0, 100.0).round() as u32);
        let clock_gfx = adlx_get_i32(mp, 5).and_then(|v| u32::try_from(v).ok());
        let clock_vram = adlx_get_i32(mp, 6).and_then(|v| u32::try_from(v).ok());
        let temp = adlx_get_f64(mp, 7).and_then(|v| (v >= 0.0).then_some(v.round() as u32));
        // Em dGPUs preferir Total Board Power (TBP); em APUs / quando ausente, GPUPower.
        let power = if gpu.has_tbp && !gpu.integrated {
            adlx_get_f64(mp, 10).or_else(|| adlx_get_f64(mp, 9))
        } else if gpu.has_power {
            adlx_get_f64(mp, 9).or_else(|| adlx_get_f64(mp, 10))
        } else {
            adlx_get_f64(mp, 9)
        };
        let fan_rpm = if gpu.has_fan_rpm {
            adlx_get_i32(mp, 11).and_then(|v| u32::try_from(v).ok())
        } else {
            None
        };
        let fan_pct = if gpu.has_fan_duty {
            m.query_interface(w!("IADLXGPUMetrics3"))
                .and_then(|m3| adlx_get_i32(m3.as_ptr(), 19))
                .and_then(|v| u32::try_from(v).ok())
        } else {
            None
        };
        Ok(AdlxSample {
            usage,
            clock_gfx,
            clock_vram,
            temp,
            power,
            fan_rpm,
            fan_pct,
        })
    }
}

struct AdlxSample {
    usage: Option<u32>,
    clock_gfx: Option<u32>,
    clock_vram: Option<u32>,
    temp: Option<u32>,
    power: Option<f64>,
    fan_rpm: Option<u32>,
    fan_pct: Option<u32>,
}

// --- ADL2 (atiadlxx.dll) ---

const ADL_OK: i32 = 0;
const ADL_PMLOG_MAX_SENSORS: usize = 256;
const PMLOG_CLK_GFXCLK: usize = 1;
const PMLOG_CLK_MEMCLK: usize = 2;
const PMLOG_CLK_VCNCLK: usize = 7;
const PMLOG_TEMP_EDGE: usize = 8;
const PMLOG_FAN_RPM: usize = 14;
const PMLOG_FAN_PERCENTAGE: usize = 15;
const PMLOG_ACTIVITY_GFX: usize = 19;
const PMLOG_ACTIVITY_MEM: usize = 20;
const PMLOG_ASIC_POWER: usize = 23;
const PMLOG_TEMP_GFX: usize = 28;
const PMLOG_THROTTLER_STATUS: usize = 35;
const PMLOG_CLK_VCN1CLK1: usize = 36;
const PMLOG_BOARD_POWER: usize = 73;

type AdlMallocFn = unsafe extern "C" fn(i32) -> *mut c_void;
type FnAdl2Create = unsafe extern "C" fn(AdlMallocFn, i32, *mut *mut c_void) -> i32;
type FnAdl2Destroy = unsafe extern "C" fn(*mut c_void) -> i32;
type FnAdl2NumAdapters = unsafe extern "C" fn(*mut c_void, *mut i32) -> i32;
type FnAdl2AdapterInfo = unsafe extern "C" fn(*mut c_void, *mut AdlAdapterInfo, i32) -> i32;
type FnAdl2QueryPmLog = unsafe extern "C" fn(*mut c_void, i32, *mut AdlPmLogDataOutput) -> i32;

#[repr(C)]
#[derive(Clone, Copy)]
struct AdlSingleSensorData {
    supported: i32,
    value: i32,
}

#[repr(C)]
struct AdlPmLogDataOutput {
    size: i32,
    sensors: [AdlSingleSensorData; ADL_PMLOG_MAX_SENSORS],
}

impl Default for AdlPmLogDataOutput {
    fn default() -> Self {
        Self {
            size: 0,
            sensors: [AdlSingleSensorData {
                supported: 0,
                value: 0,
            }; ADL_PMLOG_MAX_SENSORS],
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
struct AdlAdapterInfo {
    size: i32,
    adapter_index: i32,
    udid: [u8; 256],
    bus_number: i32,
    device_number: i32,
    function_number: i32,
    vendor_id: i32,
    adapter_name: [u8; 256],
    display_name: [u8; 256],
    present: i32,
    exist: i32,
    driver_path: [u8; 256],
    driver_path_ext: [u8; 256],
    pnp_string: [u8; 256],
    os_display_index: i32,
}

impl Default for AdlAdapterInfo {
    fn default() -> Self {
        Self {
            size: 0,
            adapter_index: 0,
            udid: [0; 256],
            bus_number: 0,
            device_number: 0,
            function_number: 0,
            vendor_id: 0,
            adapter_name: [0; 256],
            display_name: [0; 256],
            present: 0,
            exist: 0,
            driver_path: [0; 256],
            driver_path_ext: [0; 256],
            pnp_string: [0; 256],
            os_display_index: 0,
        }
    }
}

unsafe extern "C" fn adl_alloc(size: i32) -> *mut c_void {
    let Ok(bytes) = usize::try_from(size) else {
        return std::ptr::null_mut();
    };
    // SAFETY: alocação no heap padrão do processo para callback interno do ADL2.
    unsafe {
        let Ok(heap) = GetProcessHeap() else {
            return std::ptr::null_mut();
        };
        HeapAlloc(heap, HEAP_ZERO_MEMORY, bytes)
    }
}

struct AdlAdapter {
    index: i32,
    vendor: u32,
    device: u32,
    subsys: Option<u32>,
    pnp: String,
}

struct AdlContext {
    ctx: *mut c_void,
    destroy: FnAdl2Destroy,
}

impl Drop for AdlContext {
    fn drop(&mut self) {
        if !self.ctx.is_null() {
            // SAFETY: contexto criado por `ADL2_Main_Control_Create` e destruído uma única vez.
            unsafe {
                let _ = (self.destroy)(self.ctx);
            }
        }
    }
}

struct Adl2 {
    adapters: Vec<AdlAdapter>,
    query_pmlog: FnAdl2QueryPmLog,
    /// Ordem de Drop: `context` antes de `_lib`.
    context: AdlContext,
    _lib: Library,
}

impl Adl2 {
    fn open() -> Result<Self, String> {
        let lib = Library::load_system32("atiadlxx.dll")?;
        type Raw = unsafe extern "system" fn() -> isize;
        // SAFETY: assinaturas oficiais do AMD Display Library SDK (`adl_sdk.h`).
        let (create, destroy, num_adapters, adapter_info, query_pmlog) = unsafe {
            (
                std::mem::transmute::<Raw, FnAdl2Create>(lib.symbol(c"ADL2_Main_Control_Create")?),
                std::mem::transmute::<Raw, FnAdl2Destroy>(
                    lib.symbol(c"ADL2_Main_Control_Destroy")?,
                ),
                std::mem::transmute::<Raw, FnAdl2NumAdapters>(
                    lib.symbol(c"ADL2_Adapter_NumberOfAdapters_Get")?,
                ),
                std::mem::transmute::<Raw, FnAdl2AdapterInfo>(
                    lib.symbol(c"ADL2_Adapter_AdapterInfo_Get")?,
                ),
                std::mem::transmute::<Raw, FnAdl2QueryPmLog>(
                    lib.symbol(c"ADL2_New_QueryPMLogData_Get")?,
                ),
            )
        };
        let mut ctx: *mut c_void = std::ptr::null_mut();
        // SAFETY: callback válido e ponteiro local para o contexto.
        let r = unsafe { create(adl_alloc, 1, &raw mut ctx) };
        if r != ADL_OK || ctx.is_null() {
            return Err(format!("ADL2_Main_Control_Create: {r}"));
        }
        let context = AdlContext { ctx, destroy };

        let mut count = 0i32;
        // SAFETY: contexto ADL2 válido e ponteiro local.
        if unsafe { num_adapters(context.ctx, &raw mut count) } != ADL_OK || count <= 0 {
            return Ok(Self {
                adapters: Vec::new(),
                query_pmlog,
                context,
                _lib: lib,
            });
        }
        let mut raw_list = vec![AdlAdapterInfo::default(); count as usize];
        let bytes = (raw_list.len() * size_of::<AdlAdapterInfo>()) as i32;
        // SAFETY: buffer contíguo com tamanho exato em bytes.
        let ra = unsafe { adapter_info(context.ctx, raw_list.as_mut_ptr(), bytes) };
        let mut adapters = Vec::new();
        if ra == ADL_OK {
            let mut seen_bdf = Vec::new();
            for info in &raw_list {
                let bdf = (info.bus_number, info.device_number, info.function_number);
                if seen_bdf.contains(&bdf) {
                    continue;
                }
                let pnp = bytes_to_str(&info.pnp_string);
                let Some((vendor, device, subsys)) = parse_pnp_pci(&pnp) else {
                    continue;
                };
                if vendor != AMD_VENDOR {
                    continue;
                }
                seen_bdf.push(bdf);
                adapters.push(AdlAdapter {
                    index: info.adapter_index,
                    vendor,
                    device,
                    subsys,
                    pnp,
                });
            }
        }
        Ok(Self {
            adapters,
            query_pmlog,
            context,
            _lib: lib,
        })
    }

    fn find(
        &self,
        pnp: Option<&str>,
        vendor: u32,
        device: u32,
        subsys: Option<u32>,
    ) -> Option<i32> {
        if let Some(p) = pnp
            && let Some(a) = self.adapters.iter().find(|a| a.pnp.eq_ignore_ascii_case(p))
        {
            return Some(a.index);
        }
        self.adapters
            .iter()
            .find(|a| {
                a.vendor == vendor
                    && a.device == device
                    && subsys.is_none_or(|s| a.subsys.is_none_or(|x| x == s))
            })
            .map(|a| a.index)
    }

    fn query_pmlog(&self, adapter_index: i32) -> Option<AdlSample> {
        // 2 KiB on the stack: no heap allocation per tick.
        let mut out = AdlPmLogDataOutput::default();
        // SAFETY: valid ADL2 context and a live `ADLPMLogDataOutput` buffer.
        let r = unsafe { (self.query_pmlog)(self.context.ctx, adapter_index, &raw mut out) };
        if r != ADL_OK {
            return None;
        }
        let get = |idx: usize| -> Option<i32> {
            let s = out.sensors.get(idx)?;
            (s.supported != 0).then_some(s.value)
        };
        let u = |idx: usize| -> Option<u32> { get(idx).and_then(|v| u32::try_from(v).ok()) };
        Some(AdlSample {
            clock_gfx: u(PMLOG_CLK_GFXCLK),
            clock_mem: u(PMLOG_CLK_MEMCLK),
            clock_video: u(PMLOG_CLK_VCNCLK).or_else(|| u(PMLOG_CLK_VCN1CLK1)),
            temp: u(PMLOG_TEMP_GFX).or_else(|| u(PMLOG_TEMP_EDGE)),
            usage: u(PMLOG_ACTIVITY_GFX).map(|v| v.min(100)),
            mem_activity: u(PMLOG_ACTIVITY_MEM).map(|v| v.min(100)),
            power: get(PMLOG_BOARD_POWER)
                .or_else(|| get(PMLOG_ASIC_POWER))
                .and_then(|v| (v >= 0).then_some(f64::from(v))),
            fan_rpm: u(PMLOG_FAN_RPM),
            fan_pct: u(PMLOG_FAN_PERCENTAGE).map(|v| v.min(100)),
            throttle: get(PMLOG_THROTTLER_STATUS).map(|v| decode_adl_throttle(v as u32)),
        })
    }
}

struct AdlSample {
    clock_gfx: Option<u32>,
    clock_mem: Option<u32>,
    clock_video: Option<u32>,
    temp: Option<u32>,
    usage: Option<u32>,
    mem_activity: Option<u32>,
    power: Option<f64>,
    fan_rpm: Option<u32>,
    fan_pct: Option<u32>,
    throttle: Option<Vec<&'static str>>,
}

/// Decodifica o bitmask `ADL_PMLOG_THROTTLER_STATUS` (`ADL_THROTTLE_NOTIFICATION`).
fn decode_adl_throttle(bits: u32) -> Vec<&'static str> {
    const FLAGS: [(u32, &str); 3] = [
        (1 << 0, "power cap"),
        (1 << 1, "HW thermal"),
        (1 << 2, "current limit"),
    ];
    FLAGS
        .iter()
        .filter(|(f, _)| bits & *f != 0)
        .map(|(_, name)| *name)
        .collect()
}

// --- Windows PnP PCIe Link (DEVPKEY_PciDevice_CurrentLinkSpeed / CurrentLinkWidth) ---

/// `DEVPKEY_PciDevice_CurrentLinkSpeed` (pid 9) e `CurrentLinkWidth` (pid 10) de `pciprop.h`.
const PCI_DEVPROP_GUID: GUID = GUID::from_values(
    0x3AB2_2E31,
    0x8264,
    0x4B4E,
    [0x9A, 0xF5, 0xA8, 0xD2, 0xD8, 0xE3, 0x3E, 0x62],
);

fn pnp_pcie_link(instance_id: &str) -> Option<(u32, u32)> {
    use windows::Win32::Devices::Properties::DEVPROPTYPE;
    use windows::Win32::Foundation::DEVPROPKEY;

    let mut id_w = win::wide(instance_id);
    let mut devinst = 0u32;
    // SAFETY: string terminada em zero; `devinst` local.
    let cr = unsafe {
        CM_Locate_DevNodeW(
            &raw mut devinst,
            PCWSTR(id_w.as_mut_ptr()),
            CM_LOCATE_DEVNODE_NORMAL,
        )
    };
    if cr != CR_SUCCESS {
        return None;
    }
    let read_u32 = |pid: u32| -> Option<u32> {
        let key = DEVPROPKEY {
            fmtid: PCI_DEVPROP_GUID,
            pid,
        };
        let mut ptype = DEVPROPTYPE::default();
        let mut val = 0u32;
        let mut len = size_of::<u32>() as u32;
        // SAFETY: `devinst` válido; buffer local de 4 bytes com tamanho informado.
        let r = unsafe {
            CM_Get_DevNode_PropertyW(
                devinst,
                &raw const key,
                &raw mut ptype,
                Some((&raw mut val).cast::<u8>()),
                &raw mut len,
                0,
            )
        };
        (r == CR_SUCCESS && len == 4 && val > 0).then_some(val)
    };
    let speed = read_u32(9)?;
    let width = read_u32(10)?;
    Some((speed, width))
}

// --- Parsing helpers ---

fn bytes_to_str(buf: &[u8]) -> String {
    let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    String::from_utf8_lossy(&buf[..end]).trim().to_string()
}

fn parse_hex_u32(s: &str) -> Option<u32> {
    let s = s.trim().trim_start_matches("0x").trim_start_matches("0X");
    u32::from_str_radix(s, 16).ok()
}

/// Extrai `(vendor, device, subsys)` de uma string PnP PCI
/// (`PCI\VEN_1002&DEV_1681&SUBSYS_50EC17AA&REV_0A\...`).
fn parse_pnp_pci(pnp: &str) -> Option<(u32, u32, Option<u32>)> {
    let up = pnp.to_ascii_uppercase();
    let hex_after = |tag: &str| -> Option<u32> {
        let start = up.find(tag)? + tag.len();
        let tok: String = up[start..]
            .chars()
            .take_while(char::is_ascii_hexdigit)
            .collect();
        u32::from_str_radix(&tok, 16).ok()
    };
    Some((hex_after("VEN_")?, hex_after("DEV_")?, hex_after("SUBSYS_")))
}

// --- Fachada pública para `gpu.rs` ---

/// Dados estáticos de uma GPU AMD resolvida no backend ADLX (+ ADL2 opcional).
pub(super) struct AmdStatic {
    pub handle: usize,
    pub name: Option<String>,
    pub driver: Option<String>,
    pub vbios: Metric<String>,
}

/// Backend AMD (ADLX principal + ADL2 complementar). Carregado sob demanda na thread rápida.
pub(super) struct AmdBackend {
    adlx: Adlx,
    adl2: Option<Adl2>,
    /// Índice de adaptador ADL2 pareado com cada entrada em `adlx.gpus`.
    adl_map: Vec<Option<i32>>,
}

impl AmdBackend {
    pub(super) fn init() -> Result<Self, String> {
        let adlx = Adlx::open()?;
        let adl2 = Adl2::open().ok();
        let adl_map = adlx
            .gpus
            .iter()
            .map(|g| {
                adl2.as_ref()
                    .and_then(|a| a.find(g.pnp.as_deref(), g.vendor, g.device, g.subsys))
            })
            .collect();
        Ok(Self {
            adlx,
            adl2,
            adl_map,
        })
    }

    /// Casa um adaptador DXGI com a GPU correspondente no ADLX: primeiro pelo LUID exato
    /// (`IADLXGPU2::LUID`), depois por `(vendor, device, subsys)` quando único.
    pub(super) fn match_dxgi(
        &self,
        luid: (i32, u32),
        vendor: u32,
        device: u32,
        subsys: u32,
    ) -> Option<AmdStatic> {
        let handle = self
            .adlx
            .gpus
            .iter()
            .position(|g| g.luid == Some(luid))
            .or_else(|| {
                let mut hits = self.adlx.gpus.iter().enumerate().filter(|(_, g)| {
                    g.vendor == vendor && g.device == device && g.subsys.is_none_or(|s| s == subsys)
                });
                let first = hits.next().map(|(i, _)| i)?;
                hits.next().is_none().then_some(first)
            })?;
        let g = &self.adlx.gpus[handle];
        Some(AmdStatic {
            handle,
            name: g.name.clone(),
            driver: g.driver.clone(),
            vbios: g.vbios.clone().map_or_else(|| neutral(NOT_REPORTED), Ok),
        })
    }

    /// Lê todas as métricas dinâmicas de uma GPU AMD (ADLX + complemento ADL2).
    /// `encoder`, `decoder`, `other_engine`, `dedicated`, `shared`, `name`, `driver` e `vbios`
    /// são preenchidos por `gpu.rs` (WDDM/PDH + estáticos).
    pub(super) fn read(&self, handle: usize) -> Gpu {
        let Some(info) = self.adlx.gpus.get(handle) else {
            return failed_amd(format!("AMD GPU handle {handle} out of range"));
        };
        let adlx = self.adlx.read_metrics(info);
        let adl = self
            .adl2
            .as_ref()
            .zip(self.adl_map.get(handle).copied().flatten())
            .and_then(|(a, idx)| a.query_pmlog(idx));
        let (adlx_sample, adlx_err) = match adlx {
            Ok(s) => (Some(s), None),
            Err(e) => (None, Some(e)),
        };
        combine_metrics(
            info,
            adlx_sample.as_ref(),
            adlx_err.as_deref(),
            adl.as_ref(),
        )
    }
}

fn combine_metrics(
    info: &AdlxGpu,
    adlx: Option<&AdlxSample>,
    adlx_err: Option<&str>,
    adl: Option<&AdlSample>,
) -> Gpu {
    let or_missing = |opt: Option<u32>| -> Metric<u32> {
        match (opt, adlx_err) {
            (Some(v), _) => Ok(v),
            (None, Some(e)) => fail(e.to_string()),
            (None, None) => neutral(NOT_REPORTED),
        }
    };
    let clock = |val: Option<u32>, max: u32| -> Metric<(u32, u32)> {
        match (val, adlx_err) {
            (Some(c), _) => Ok((c, max)),
            (None, Some(e)) => fail(e.to_string()),
            (None, None) => neutral(NOT_REPORTED),
        }
    };
    let usage = or_missing(
        adlx.and_then(|s| s.usage)
            .or_else(|| adl.and_then(|s| s.usage)),
    );
    let temp = or_missing(
        adlx.and_then(|s| s.temp)
            .or_else(|| adl.and_then(|s| s.temp)),
    );
    let clock_graphics = clock(
        adlx.and_then(|s| s.clock_gfx)
            .or_else(|| adl.and_then(|s| s.clock_gfx)),
        info.max_gfx_mhz,
    );
    let clock_mem = clock(
        adlx.and_then(|s| s.clock_vram)
            .or_else(|| adl.and_then(|s| s.clock_mem)),
        info.max_vram_mhz,
    );
    let clock_video = match adl.and_then(|s| s.clock_video) {
        Some(c) => Ok((c, 0)),
        None => neutral(NOT_REPORTED),
    };
    let mem_activity = match adl.and_then(|s| s.mem_activity) {
        Some(v) => Ok(v),
        None => neutral(NOT_REPORTED),
    };
    let power_val = adlx
        .and_then(|s| s.power)
        .or_else(|| adl.and_then(|s| s.power));
    let power = match (power_val, adlx_err) {
        (Some(p), _) => Ok((p, info.power_limit_w)),
        (None, Some(e)) => fail(e.to_string()),
        (None, None) => neutral(NOT_REPORTED),
    };
    let fans = resolve_fans(
        info.integrated,
        adlx.and_then(|s| s.fan_pct)
            .or_else(|| adl.and_then(|s| s.fan_pct)),
        adlx.and_then(|s| s.fan_rpm)
            .or_else(|| adl.and_then(|s| s.fan_rpm)),
    );
    let pcie_link = info.pcie_link.map_or_else(|| neutral(NOT_REPORTED), Ok);
    let throttle = adl
        .and_then(|s| s.throttle.clone())
        .map_or_else(|| neutral(NOT_REPORTED), Ok);

    Gpu {
        index: 0,
        no_nvml: None,
        power_is_apu: info.integrated,
        name: fail(""),
        driver: fail(""),
        vbios: fail(""),
        usage,
        mem_activity,
        dedicated: fail(""),
        shared: fail(""),
        physical: neutral(NOT_REPORTED),
        temp,
        temp_slowdown: neutral(NOT_REPORTED),
        temp_margin: neutral(NOT_REPORTED),
        clock_graphics,
        clock_sm: neutral(NOT_APPLICABLE),
        clock_mem,
        clock_video,
        power,
        fans,
        pcie_link,
        encoder: neutral(NOT_REPORTED),
        decoder: neutral(NOT_REPORTED),
        unified_video: false,
        other_engine: fail(""),
        other_engine_2: neutral("no other engine reported"),
        pstate: neutral(NOT_APPLICABLE),
        throttle,
    }
}

fn resolve_fans(integrated: bool, pct: Option<u32>, rpm: Option<u32>) -> Metric<Vec<Fan>> {
    if integrated && pct.is_none() && rpm.is_none() {
        return neutral(INTEGRATED_NO_FAN);
    }
    if pct.is_none() && rpm.is_none() {
        return neutral(NOT_REPORTED);
    }
    Ok(vec![Fan {
        percent: pct.map_or_else(|| neutral(NOT_REPORTED), Ok),
        rpm: match rpm {
            Some(0) => neutral("stopped"),
            Some(r) => Ok(r),
            None => neutral(NOT_REPORTED),
        },
    }])
}

fn failed_amd(cause: String) -> Gpu {
    let m = crate::model::Missing::Fail(cause.into());
    Gpu {
        index: 0,
        no_nvml: None,
        power_is_apu: false,
        name: Err(m.clone()),
        driver: Err(m.clone()),
        vbios: Err(m.clone()),
        usage: Err(m.clone()),
        mem_activity: Err(m.clone()),
        dedicated: Err(m.clone()),
        shared: Err(m.clone()),
        physical: Err(m.clone()),
        temp: Err(m.clone()),
        temp_slowdown: Err(m.clone()),
        temp_margin: Err(m.clone()),
        clock_graphics: Err(m.clone()),
        clock_sm: Err(m.clone()),
        clock_mem: Err(m.clone()),
        clock_video: Err(m.clone()),
        power: Err(m.clone()),
        fans: Err(m.clone()),
        pcie_link: Err(m.clone()),
        encoder: Err(m.clone()),
        decoder: Err(m.clone()),
        unified_video: false,
        other_engine: Err(m.clone()),
        other_engine_2: Err(m.clone()),
        pstate: Err(m.clone()),
        throttle: Err(m),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_pnp_pci_amd() {
        assert_eq!(
            parse_pnp_pci(r"PCI\VEN_1002&DEV_1681&SUBSYS_50EC17AA&REV_0A\4&16C80E00&0&0041"),
            Some((0x1002, 0x1681, Some(0x50EC_17AA)))
        );
        assert_eq!(
            parse_pnp_pci(r"pci\ven_1002&dev_744c\0"),
            Some((0x1002, 0x744C, None))
        );
        assert_eq!(parse_pnp_pci("ROOT\\BASICDISPLAY\\0000"), None);
    }

    #[test]
    fn pcie_gen_do_adlx() {
        assert_eq!(pcie_gen_from_adlx_bus(0), None);
        assert_eq!(pcie_gen_from_adlx_bus(1), None);
        assert_eq!(pcie_gen_from_adlx_bus(3), Some(1));
        assert_eq!(pcie_gen_from_adlx_bus(5), Some(3));
        assert_eq!(pcie_gen_from_adlx_bus(6), Some(4));
        assert_eq!(pcie_gen_from_adlx_bus(7), Some(5));
    }

    #[test]
    fn decodifica_throttle_adl() {
        assert_eq!(decode_adl_throttle(0), Vec::<&str>::new());
        assert_eq!(decode_adl_throttle(1), vec!["power cap"]);
        assert_eq!(
            decode_adl_throttle(0b111),
            vec!["power cap", "HW thermal", "current limit"]
        );
    }

    #[test]
    fn fans_integrada_e_dedicada() {
        assert_eq!(resolve_fans(true, None, None), neutral(INTEGRATED_NO_FAN));
        assert_eq!(resolve_fans(false, None, None), neutral(NOT_REPORTED));
        let dgpu = resolve_fans(false, Some(45), Some(1450)).expect("fan dGPU");
        assert_eq!(dgpu.len(), 1);
        assert_eq!(dgpu[0].percent, Ok(45));
        assert_eq!(dgpu[0].rpm, Ok(1450));
        let zero = resolve_fans(false, Some(0), Some(0)).expect("zero rpm");
        assert_eq!(zero[0].rpm, neutral("stopped"));
    }
}
