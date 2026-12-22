//! GPU: NVML (uso, clocks, potência, fans, PCIe, encoder/decoder, P-state, throttling) e a
//! VRAM do WDDM pelo PDH `\GPU Adapter Memory(*)` (igual ao Gerenciador de Tarefas).
//!
//! O adaptador do PDH é identificado pelo LUID (`luid_0x<alto>_0x<baixo>_phys_N`), obtido do
//! DXGI casando fabricante, dispositivo e subsistema PCI com o NVML. PCIe TX/RX custam ~23 ms
//! cada: ficam na thread lenta (`GpuSlowCollector`).
//!
//! GPUs sem NVML (AMD, Intel, ou NVIDIA com o NVML em falha) entram depois das do NVML, só pelo
//! DXGI e pelo PDH: nome, driver, VRAM e o uso das engines (`\GPU Engine(*)`, a mesma conta do
//! Gerenciador de Tarefas). Essa consulta tem centenas de instâncias: só existe na thread rápida
//! quando há uma GPU assim.

use nvml_wrapper::Device;
use nvml_wrapper::Nvml;
use nvml_wrapper::bitmasks::device::ThrottleReasons;
use nvml_wrapper::enum_wrappers::device::{
    Clock, PcieUtilCounter, TemperatureSensor, TemperatureThreshold,
};
use nvml_wrapper::error::NvmlError;
use windows::Win32::Foundation::{FreeLibrary, HMODULE};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE, IDXGIDevice, IDXGIFactory1,
};
use windows::Win32::System::LibraryLoader::{
    GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
};
use windows::core::{Interface, PCSTR, PCWSTR};

use std::collections::HashMap;
use std::time::{Duration, Instant};

use super::amd_gpu::{AMD_VENDOR, AmdBackend};
use super::gpu_engine::{AdapterUse, EngineCollector, Engines, aggregate_adapter_use};
use super::vram::VramCollector;
use crate::model::{Fan, Gpu, GpuSlow, Metric, Missing, Reason, fail, neutral};
use crate::pdh::{PdhError, Query, Slot};
use crate::win;

const NVIDIA: u32 = 0x10DE;
/// Adaptadores da Microsoft (Basic Render, Remote Display): sem hardware próprio.
const MICROSOFT: u32 = 0x1414;
/// Campos só do NVML numa GPU de outro fabricante (estado neutro do inventário).
pub const NO_NVML: &str = "needs NVML (NVIDIA only)";
const AMD_NO_PCIE_BW: &str = "not reported by AMD driver";
const NO_GPU: &str = "no GPU found (NVML and DXGI)";

/// Adaptador DXGI.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Adapter {
    vendor: u32,
    device: u32,
    subsys: u32,
    luid_high: i32,
    luid_low: u32,
    shared_total: u64,
    dedicated_total: u64,
    name: String,
    /// Versão do driver de modo usuário ("32.0.15.8180"), quando o DXGI informa.
    driver: Option<String>,
    /// Adaptador de software (WARP).
    software: bool,
}

/// Versão do driver pelo `CheckInterfaceSupport` (quatro partes de 16 bits).
fn driver_version(v: i64) -> String {
    let v = v.cast_unsigned();
    format!(
        "{}.{}.{}.{}",
        v >> 48,
        (v >> 32) & 0xFFFF,
        (v >> 16) & 0xFFFF,
        v & 0xFFFF
    )
}

fn dxgi_adapters() -> Result<Vec<Adapter>, String> {
    // SAFETY: cria só a fábrica (nenhum dispositivo D3D, nenhum driver de modo usuário).
    let factory: IDXGIFactory1 =
        unsafe { CreateDXGIFactory1() }.map_err(|e| format!("CreateDXGIFactory1: {e}"))?;
    let mut out = Vec::new();
    for i in 0.. {
        // SAFETY: fábrica válida; erro (DXGI_ERROR_NOT_FOUND) encerra a lista.
        let Ok(a) = (unsafe { factory.EnumAdapters1(i) }) else {
            break;
        };
        // SAFETY: adaptador válido.
        if let Ok(d) = unsafe { a.GetDesc1() } {
            let len = d.Description.iter().position(|&c| c == 0).unwrap_or(128);
            // SAFETY: adaptador válido; só consulta a versão do driver registrada.
            let driver = unsafe { a.CheckInterfaceSupport(&IDXGIDevice::IID) }
                .ok()
                .map(driver_version);
            out.push(Adapter {
                vendor: d.VendorId,
                device: d.DeviceId,
                subsys: d.SubSysId,
                luid_high: d.AdapterLuid.HighPart,
                luid_low: d.AdapterLuid.LowPart,
                shared_total: d.SharedSystemMemory as u64,
                dedicated_total: d.DedicatedVideoMemory as u64,
                name: String::from_utf16_lossy(&d.Description[..len])
                    .trim()
                    .to_string(),
                driver,
                software: d.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0.cast_unsigned() != 0,
            });
        }
    }
    Ok(out)
}

/// Adaptador DXGI da GPU do NVML (`pci_device_id` = dispositivo << 16 | fabricante). Vários
/// adaptadores iguais (mesmo modelo e placa) não têm como ser distinguidos: estado neutro.
fn match_adapter(adapters: &[Adapter], pci_device_id: u32, subsys: Option<u32>) -> Metric<Adapter> {
    let (vendor, device) = (pci_device_id & 0xFFFF, pci_device_id >> 16);
    let found: Vec<&Adapter> = adapters
        .iter()
        .filter(|a| {
            a.vendor == vendor && a.device == device && subsys.is_none_or(|s| s == a.subsys)
        })
        .collect();
    let mut luids: Vec<(i32, u32)> = found.iter().map(|a| (a.luid_high, a.luid_low)).collect();
    luids.sort_unstable();
    luids.dedup();
    match (found.first(), luids.len()) {
        (Some(a), 1) => Ok((*a).clone()),
        (None, _) => fail("NVML GPU not found in DXGI"),
        // Estado neutro do inventário: sem como distinguir placas idênticas.
        _ => neutral("several identical GPUs: NVML-DXGI matching pending"),
    }
}

/// Adaptador DXGI da GPU `index` do NVML (pelo PCI).
fn adapter_of(n: &Nvml, index: u32, adapters: &Result<Vec<Adapter>, String>) -> Metric<Adapter> {
    let d = n
        .device_by_index(index)
        .map_err(|e| Missing::Fail(format!("NVML: {e}").into()))?;
    let p = d
        .pci_info()
        .map_err(|e| Missing::Fail(format!("NVML pci_info: {e}").into()))?;
    let a = adapters
        .as_ref()
        .map_err(|e| Missing::Fail(e.clone().into()))?;
    match_adapter(a, p.pci_device_id, p.pci_sub_system_id)
}

/// Adaptadores de hardware que o NVML não cobre, com o motivo da falta do NVML. `nvml`: o
/// `pci_device_id` de cada GPU do NVML (`None` = PCI desconhecido: toda NVIDIA fica com o NVML),
/// ou a falha do NVML. Um LUID repetido no DXGI é um adaptador só.
fn dxgi_only(adapters: &[Adapter], nvml: Result<&[Option<u32>], &str>) -> Vec<(Adapter, Missing)> {
    let mut seen: Vec<(i32, u32)> = Vec::new();
    let mut out = Vec::new();
    for a in adapters {
        let luid = (a.luid_high, a.luid_low);
        if a.software || a.vendor == MICROSOFT || seen.contains(&luid) {
            continue;
        }
        seen.push(luid);
        let why = match (a.vendor, nvml) {
            (NVIDIA, Ok(ids)) => {
                let covered = ids
                    .iter()
                    .any(|id| id.is_none_or(|id| id & 0xFFFF == a.vendor && id >> 16 == a.device));
                if covered {
                    continue;
                }
                Missing::Fail("NVIDIA GPU not listed by NVML".into())
            }
            (NVIDIA, Err(e)) => Missing::Fail(e.to_string().into()),
            _ => Missing::Neutral(NO_NVML.into()),
        };
        out.push((a.clone(), why));
    }
    out
}

/// De onde vêm as leituras de uma GPU.
#[derive(Clone, Debug)]
enum Source {
    /// GPU do NVML (índice dele).
    Nvml(u32),
    /// GPU AMD via ADLX (+ complemento ADL2), com o handle no `AmdBackend`.
    Amd(usize),
    /// Só DXGI e PDH, com o motivo da falta do backend de telemetria.
    Dxgi(Adapter, Missing),
}

/// GPUs do wintop, na mesma ordem nas threads rápida e lenta: as do NVML e depois as do DXGI
/// (na thread rápida, GPUs AMD casadas no ADLX entram como `Source::Amd`).
fn gpu_list(
    nvml: &Result<Nvml, String>,
    amd: Option<&AmdBackend>,
) -> Vec<(Source, Metric<Adapter>)> {
    let adapters = dxgi_adapters();
    let mut out = Vec::new();
    let mut ids = Vec::new();
    if let Ok(n) = nvml {
        for i in 0..n.device_count().unwrap_or(0) {
            let Ok(d) = n.device_by_index(i) else {
                continue;
            };
            ids.push(d.pci_info().ok().map(|p| p.pci_device_id));
            out.push((Source::Nvml(i), adapter_of(n, i, &adapters)));
        }
    }
    if let Ok(list) = &adapters {
        let nv = nvml
            .as_ref()
            .map(|_| ids.as_slice())
            .map_err(String::as_str);
        for (a, why) in dxgi_only(list, nv) {
            if a.vendor == AMD_VENDOR
                && let Some(backend) = amd
                && let Some(st) =
                    backend.match_dxgi((a.luid_high, a.luid_low), a.vendor, a.device, a.subsys)
            {
                out.push((Source::Amd(st.handle), Ok(a)));
            } else {
                out.push((Source::Dxgi(a.clone(), why), Ok(a)));
            }
        }
    }
    out
}

/// Um reset do driver (TDR), uma atualização dele ou uma eGPU reconectada trocam o LUID do
/// adaptador: as instâncias do PDH somem do prefixo guardado. A associação é refeita, no máximo
/// a cada `REMATCH_EVERY`.
const REMATCH_EVERY: std::time::Duration = std::time::Duration::from_secs(30);
pub(super) const NO_PDH_INSTANCE: &str = "adapter has no PDH instance";

fn lost_adapter<T>(m: &Metric<T>) -> bool {
    matches!(m, Err(Missing::Fail(c)) if c == NO_PDH_INSTANCE)
}

/// Prefixo da instância PDH de um LUID (comparado sem diferenciar maiúsculas).
fn luid_prefix(high: i32, low: u32) -> String {
    format!("luid_0x{:08x}_0x{low:08x}_phys_", high.cast_unsigned())
}

fn prefix_of(a: &Adapter) -> String {
    luid_prefix(a.luid_high, a.luid_low)
}

/// Soma das instâncias PDH de um adaptador.
#[cfg(test)]
fn sum_for(items: &[(String, f64)], prefix: &str) -> Option<f64> {
    let mut hit = false;
    let total = items
        .iter()
        .filter(|(n, _)| win::starts_with_ignore_ascii_case(n, prefix))
        .inspect(|_| hit = true)
        .map(|(_, v)| *v)
        .sum();
    hit.then_some(total)
}

/// Soma um contador `\GPU Adapter Memory(*)` para cada adaptador em uma única passagem sem alocar
/// `String` por instância PDH.
fn sum_adapter_memory(
    q: &Query,
    slot: &Slot,
    prefixes: &[Option<&str>],
) -> Result<Vec<Option<f64>>, PdhError> {
    let mut sums = vec![None; prefixes.len()];
    q.for_each_array(slot, |name, v| {
        for (sum, pref) in sums.iter_mut().zip(prefixes) {
            if let Some(p) = pref
                && win::starts_with_ignore_ascii_case(name, p)
            {
                *sum = Some(sum.unwrap_or(0.0) + v);
            }
        }
    })?;
    Ok(sums)
}

fn nv<T>(r: Result<T, NvmlError>) -> Metric<T> {
    r.or_else(|e| match e {
        NvmlError::NotSupported => fail("not supported by NVML"),
        e => fail(format!("NVML: {e}")),
    })
}

const THROTTLE_NAMES: [(ThrottleReasons, &str); 9] = [
    (ThrottleReasons::GPU_IDLE, "idle"),
    (
        ThrottleReasons::APPLICATIONS_CLOCKS_SETTING,
        "applications clocks",
    ),
    (ThrottleReasons::SW_POWER_CAP, "power cap"),
    (ThrottleReasons::HW_SLOWDOWN, "HW slowdown"),
    (ThrottleReasons::SYNC_BOOST, "sync boost"),
    (ThrottleReasons::SW_THERMAL_SLOWDOWN, "SW thermal"),
    (ThrottleReasons::HW_THERMAL_SLOWDOWN, "HW thermal"),
    (ThrottleReasons::HW_POWER_BRAKE_SLOWDOWN, "HW power brake"),
    (ThrottleReasons::DISPLAY_CLOCK_SETTING, "display clock"),
];

fn throttle_names(r: ThrottleReasons) -> Vec<&'static str> {
    THROTTLE_NAMES
        .iter()
        .filter(|(f, _)| r.contains(*f))
        .map(|(_, n)| *n)
        .collect()
}

/// NVML único do processo, dividido entre as threads rápida e lenta (`Nvml` é Send + Sync): um
/// só `nvmlInit`/`nvmlShutdown`, sem corrida entre as threads no início e no fim.
pub type SharedNvml = std::sync::Arc<Result<Nvml, String>>;

#[repr(C)]
struct NvmlMarginTemperatureV1 {
    version: u32,
    margin_temperature: i32,
}

const NVML_MARGIN_TEMP_V1: u32 =
    (std::mem::size_of::<NvmlMarginTemperatureV1>() as u32) | (1 << 24);
const NVML_SUCCESS: u32 = 0;
const NVML_ERROR_NOT_SUPPORTED: u32 = 3;

type NvmlMarginFn =
    unsafe extern "C" fn(*mut std::ffi::c_void, *mut NvmlMarginTemperatureV1) -> u32;

/// Optional handle to `System32\nvml.dll` resolving `nvmlDeviceGetMarginTemperature`,
/// which `nvml-wrapper` 0.13 does not expose on `Device`.
struct NvmlMargin {
    module: HMODULE,
    func: NvmlMarginFn,
}

// SAFETY: `HMODULE` and function pointers in a loaded DLL remain valid across threads until
// `FreeLibrary` in `Drop`; `GpuCollector` owns the handle exclusively.
unsafe impl Send for NvmlMargin {}

impl NvmlMargin {
    fn open() -> Option<Self> {
        let path = win::system_dir()?.join("nvml.dll");
        let wide = win::wide(&path.to_string_lossy());
        #[expect(
            clippy::disallowed_methods,
            reason = "official NVIDIA NVML DLL loaded from System32 by absolute path"
        )]
        // SAFETY: NUL-terminated absolute path in System32 with search restricted to System32.
        let module =
            unsafe { LoadLibraryExW(PCWSTR(wide.as_ptr()), None, LOAD_LIBRARY_SEARCH_SYSTEM32) }
                .ok()?;
        // SAFETY: `module` is a live HMODULE from `LoadLibraryExW` and symbol name is static NUL-terminated.
        let Some(sym) = (unsafe {
            GetProcAddress(
                module,
                PCSTR(c"nvmlDeviceGetMarginTemperature".as_ptr().cast()),
            )
        }) else {
            // SAFETY: releasing the module handle just acquired above.
            unsafe {
                let _ = FreeLibrary(module);
            }
            return None;
        };
        // SAFETY: `nvmlDeviceGetMarginTemperature` has ABI
        // `extern "C" fn(nvmlDevice_t, *mut nvmlMarginTemperature_v1_t) -> nvmlReturn_t`.
        let func: NvmlMarginFn = unsafe { std::mem::transmute(sym) };
        Some(Self { module, func })
    }

    fn read(&self, d: &Device<'_>) -> Metric<i32> {
        let mut info = NvmlMarginTemperatureV1 {
            version: NVML_MARGIN_TEMP_V1,
            margin_temperature: 0,
        };
        // SAFETY: `d` is a live NVML device from the same `nvml.dll`; `info.version` matches v1 layout.
        let rc = unsafe { (self.func)(d.handle().cast(), &mut info) };
        decode_nvml_margin(rc, info.margin_temperature)
    }
}

impl Drop for NvmlMargin {
    fn drop(&mut self) {
        // SAFETY: `self.module` was loaded via `LoadLibraryExW` and no references outlive `self`.
        unsafe {
            let _ = FreeLibrary(self.module);
        }
    }
}

fn decode_nvml_margin(rc: u32, margin: i32) -> Metric<i32> {
    match rc {
        NVML_SUCCESS => Ok(margin),
        NVML_ERROR_NOT_SUPPORTED => neutral("not supported by NVML"),
        other => fail(format!("NVML margin temp error ({other})")),
    }
}

/// NVML carregado de System32 por caminho absoluto.
pub fn init_nvml() -> Result<Nvml, String> {
    let lib = win::system_dir()
        .ok_or("GetSystemDirectoryW failed")?
        .join("nvml.dll");
    Nvml::builder()
        .lib_path(lib.as_os_str())
        .init()
        .map_err(|e| format!("NVML ({}): {e}", lib.display()))
}

/// Dados fixos de cada GPU.
struct Static {
    source: Source,
    name: Metric<String>,
    driver: Metric<String>,
    vbios: Metric<String>,
    total: Metric<u64>,
    /// Prefixo PDH e limite da memória compartilhada, ou o motivo da falha da associação.
    adapter: Metric<(String, u64)>,
}

fn statics(nvml: &Result<Nvml, String>, amd: Option<&AmdBackend>) -> Vec<Static> {
    gpu_list(nvml, amd)
        .into_iter()
        .map(|(source, adapter)| {
            let adapter_info = adapter.clone();
            let adapter = adapter.map(|a| (prefix_of(&a), a.shared_total));
            match (&source, nvml) {
                (Source::Nvml(i), Ok(n)) => {
                    let d = nv(n.device_by_index(*i));
                    let get = |f: &dyn Fn(&Device<'_>) -> Metric<String>| {
                        d.as_ref().map_err(Clone::clone).and_then(f)
                    };
                    Static {
                        name: get(&|d| nv(d.name())),
                        vbios: get(&|d| nv(d.vbios_version())),
                        total: d
                            .as_ref()
                            .map_err(Clone::clone)
                            .and_then(|d| nv(d.memory_info().map(|m| m.total))),
                        driver: nv(n.sys_driver_version()),
                        source,
                        adapter,
                    }
                }
                (Source::Amd(_), _) => {
                    let a = adapter_info.ok();
                    let amd_st = amd.and_then(|b| {
                        let ad = a.as_ref()?;
                        b.match_dxgi((ad.luid_high, ad.luid_low), ad.vendor, ad.device, ad.subsys)
                    });
                    let name = amd_st
                        .as_ref()
                        .and_then(|s| s.name.clone())
                        .or_else(|| a.as_ref().map(|x| x.name.clone()))
                        .map_or_else(|| fail("AMD GPU name missing"), Ok);
                    let driver = amd_st
                        .as_ref()
                        .and_then(|s| s.driver.clone())
                        .or_else(|| a.as_ref().and_then(|x| x.driver.clone()))
                        .map_or_else(|| fail("driver version not reported by DXGI"), Ok);
                    let vbios = amd_st.map_or_else(|| neutral(AMD_NO_PCIE_BW), |s| s.vbios);
                    let total = a.as_ref().map_or_else(
                        || fail("AMD GPU adapter missing"),
                        |x| Ok(x.dedicated_total),
                    );
                    Static {
                        name,
                        driver,
                        vbios,
                        total,
                        source,
                        adapter,
                    }
                }
                (Source::Dxgi(a, why), _) => Static {
                    name: Ok(a.name.clone()),
                    driver: a
                        .driver
                        .clone()
                        .map_or_else(|| fail("driver version not reported by DXGI"), Ok),
                    vbios: Err(why.clone()),
                    total: Ok(a.dedicated_total),
                    source,
                    adapter,
                },
                // Lista do NVML com o NVML em falha: não acontece (`gpu_list`).
                (Source::Nvml(_), Err(e)) => Static {
                    name: fail(e.clone()),
                    driver: fail(e.clone()),
                    vbios: fail(e.clone()),
                    total: fail(e.clone()),
                    source,
                    adapter,
                },
            }
        })
        .collect()
}

fn should_rematch(lost_any: bool, any_adapter_fail: bool, elapsed: std::time::Duration) -> bool {
    (lost_any || any_adapter_fail) && elapsed >= REMATCH_EVERY
}

/// Inventário compartilhado das GPUs (estáticos + prefixos LUID/DXGI) com retentativa de
/// associação após reset de driver ou eGPU desconectada.
struct GpuInventory {
    gpus: Vec<Static>,
    rematched: Instant,
}

impl GpuInventory {
    fn new(nvml: &Result<Nvml, String>, amd: Option<&AmdBackend>) -> Self {
        Self {
            gpus: statics(nvml, amd),
            rematched: Instant::now(),
        }
    }

    fn ensure_ready(
        &mut self,
        nvml: &Result<Nvml, String>,
        amd: Option<&AmdBackend>,
    ) -> Result<bool, Missing> {
        let mut rematched = false;
        if self.gpus.is_empty() && self.rematched.elapsed() >= REMATCH_EVERY {
            self.rematched = Instant::now();
            self.gpus = statics(nvml, amd);
            rematched = true;
        }
        if self.gpus.is_empty() {
            return match nvml {
                Err(e) => Err(Missing::Fail(e.clone().into())),
                Ok(_) => Err(Missing::Fail(NO_GPU.into())),
            };
        }
        Ok(rematched)
    }

    fn maybe_rematch(
        &mut self,
        nvml: &Result<Nvml, String>,
        amd: Option<&AmdBackend>,
        lost_any: bool,
    ) -> bool {
        let any_fail = self
            .gpus
            .iter()
            .any(|s| matches!(s.adapter, Err(Missing::Fail(_))));
        if should_rematch(lost_any, any_fail, self.rematched.elapsed()) {
            self.rematched = Instant::now();
            self.gpus = statics(nvml, amd);
            return true;
        }
        false
    }

    fn prefixes(&self) -> Vec<Option<&str>> {
        self.gpus
            .iter()
            .map(|s| s.adapter.as_ref().ok().map(|(p, _)| p.as_str()))
            .collect()
    }
}

/// Inicializa o backend AMD (ADLX + ADL2) apenas se houver adaptador AMD no DXGI.
fn init_amd_if_present() -> Option<AmdBackend> {
    let has_amd = dxgi_adapters()
        .ok()?
        .iter()
        .any(|a| !a.software && a.vendor == AMD_VENDOR);
    if !has_amd {
        return None;
    }
    match AmdBackend::init() {
        Ok(b) => Some(b),
        Err(e) => {
            crate::debug::debug_log!("gpu", "AMD ADLX unavailable: {e}");
            None
        }
    }
}

pub struct GpuCollector {
    nvml: SharedNvml,
    nvml_margin: Option<NvmlMargin>,
    amd: Option<AmdBackend>,
    inv: GpuInventory,
    query: Query,
    dedicated: Slot,
    shared: Slot,
    /// `\GPU Engine(*)` do adaptador (uso sem NVML e a engine fora o 3D e o vídeo), e as
    /// coletas desde que entrou (taxa). ~540 instâncias, ~1 ms por coleta (medido na RTX 5070 Ti).
    engines: Option<Slot>,
    engine_samples: u32,
    /// One per inventory position; cleared when the inventory is rebuilt.
    nvml_cache: Vec<NvmlCache>,
}

impl GpuCollector {
    pub fn new(nvml: SharedNvml) -> Self {
        let query = Query::open();
        let dedicated = query.add(r"\GPU Adapter Memory(*)\Dedicated Usage");
        let shared = query.add(r"\GPU Adapter Memory(*)\Shared Usage");
        let amd = init_amd_if_present();
        let inv = GpuInventory::new(nvml.as_ref(), amd.as_ref());
        let nvml_margin = nvml.is_ok().then(NvmlMargin::open).flatten();
        let mut c = Self {
            nvml,
            nvml_margin,
            amd,
            inv,
            query,
            dedicated,
            shared,
            engines: None,
            engine_samples: 0,
            nvml_cache: Vec::new(),
        };
        c.open_engines();
        c
    }

    /// Abre o contador das engines (uso sem NVML; a engine fora o 3D e o vídeo em todas).
    fn open_engines(&mut self) {
        if !self.inv.gpus.is_empty() && self.engines.is_none() {
            self.engines = Some(self.query.add(r"\GPU Engine(*)\Utilization Percentage"));
            self.engine_samples = 0;
        }
    }

    pub fn read(&mut self) -> Metric<Vec<Gpu>> {
        // Lista vazia (GPU fora do DXGI no meio de um reset, eGPU ainda não conectada): procura
        // de novo, no mesmo ritmo da nova associação.
        match self.inv.ensure_ready(self.nvml.as_ref(), self.amd.as_ref()) {
            Ok(true) => {
                self.nvml_cache.clear();
                self.open_engines();
            }
            Ok(false) => {}
            Err(m) => return Err(m),
        }
        self.nvml_cache
            .resize_with(self.inv.gpus.len(), NvmlCache::default);
        let sampled = self.query.collect();
        let prefixes = self.inv.prefixes();
        let dedicated = sampled
            .clone()
            .and_then(|()| sum_adapter_memory(&self.query, &self.dedicated, &prefixes));
        let shared = sampled
            .clone()
            .and_then(|()| sum_adapter_memory(&self.query, &self.shared, &prefixes));
        if sampled.is_ok() && self.engines.is_some() {
            self.engine_samples = self.engine_samples.saturating_add(1);
        }
        let engines: Metric<Vec<AdapterUse>> = match &self.engines {
            None => fail("GPU engine query is closed"),
            Some(slot) => match (&sampled, slot) {
                (_, Err(e)) | (Err(e), _) => fail(e.clone()),
                // 1ª coleta: a taxa ainda não existe (não é "0%").
                _ if self.engine_samples < 2 => neutral("waiting for a second sample"),
                _ => aggregate_adapter_use(&prefixes, |emit| self.query.for_each_array(slot, emit))
                    .or_else(fail),
            },
        };
        let nvml_cache = &mut self.nvml_cache;
        let out = self
            .inv
            .gpus
            .iter()
            .zip(nvml_cache.iter_mut())
            .enumerate()
            .map(|(pos, (s, cache))| {
                let vram = |sums: &Result<Vec<Option<f64>>, PdhError>| -> Metric<u64> {
                    s.adapter.as_ref().map_err(Clone::clone)?;
                    let sums = sums
                        .as_ref()
                        .map_err(|e| Missing::Fail(e.message.clone().into()))?;
                    sums[pos]
                        .map(|v| v as u64)
                        .map_or_else(|| fail(NO_PDH_INSTANCE), Ok)
                };
                let shared_total = s.adapter.as_ref().map_or(0, |a| a.1);
                let used_vram = vram(&dedicated);
                let mut g = match (&s.source, self.nvml.as_ref(), self.amd.as_ref()) {
                    (Source::Nvml(i), Ok(n), _) => {
                        read_device(n, *i, self.nvml_margin.as_ref(), cache)
                    }
                    (Source::Nvml(i), Err(e), _) => failed_gpu(*i, e.clone()),
                    (Source::Amd(h), _, Some(amd)) => {
                        let mut g = amd.read(*h);
                        let used = if lost_adapter(&used_vram) {
                            fail(NO_PDH_INSTANCE)
                        } else {
                            s.adapter.as_ref().map_err(Clone::clone).and_then(|_| {
                                engines
                                    .as_ref()
                                    .map(|v| v[pos].clone())
                                    .map_err(Clone::clone)
                            })
                        };
                        apply_pdh_engines(&mut g, &used);
                        g
                    }
                    (Source::Amd(_), _, None) => failed_gpu(pos as u32, "AMD backend missing"),
                    // LUID trocado (reset): sem instância do prefixo, as engines dariam 0% falso.
                    (Source::Dxgi(_, why), _, _) if lost_adapter(&used_vram) => {
                        dxgi_gpu(why, &fail(NO_PDH_INSTANCE))
                    }
                    (Source::Dxgi(_, why), _, _) => {
                        let used = s.adapter.as_ref().map_err(Clone::clone).and_then(|_| {
                            engines
                                .as_ref()
                                .map(|v| v[pos].clone())
                                .map_err(Clone::clone)
                        });
                        dxgi_gpu(why, &used)
                    }
                };
                // Engine fora o 3D e o vídeo, pelo LUID (sem instância do prefixo: falha, nunca
                // um 0% falso).
                if matches!(s.source, Source::Nvml(_)) {
                    g.other_engine = match (&s.adapter, &engines) {
                        (Err(e), _) | (_, Err(e)) => Err(e.clone()),
                        _ if lost_adapter(&used_vram) => fail(NO_PDH_INSTANCE),
                        (Ok(_), Ok(all)) => other_engine(Ok(all[pos].other.clone())),
                    };
                    g.other_engine_2 = match (&s.adapter, &engines) {
                        (Err(e), _) | (_, Err(e)) => Err(e.clone()),
                        _ if lost_adapter(&used_vram) => fail(NO_PDH_INSTANCE),
                        (Ok(_), Ok(all)) => other_engine(Ok(all[pos].other_second.clone())),
                    };
                }
                g.index = pos as u32;
                g.name.clone_from(&s.name);
                g.vbios.clone_from(&s.vbios);
                g.driver.clone_from(&s.driver);
                g.dedicated = used_vram.and_then(|u| Ok((u, s.total.clone()?)));
                g.shared = vram(&shared).map(|u| (u, shared_total));
                g
            })
            .collect::<Vec<Gpu>>();
        // LUID trocado (reset do driver), ou a associação anterior falhou (a GPU sumiu do DXGI
        // no meio do reset): associa de novo para a próxima coleta. GPUs idênticas (neutro) não.
        let lost_any = out.iter().any(|g| lost_adapter(&g.dedicated));
        if self
            .inv
            .maybe_rematch(self.nvml.as_ref(), self.amd.as_ref(), lost_any)
        {
            self.nvml_cache.clear();
            self.open_engines();
        }
        Ok(out)
    }
}

/// Engine fora o 3D e o vídeo, arredondada (`None` = o adaptador não tem outra).
fn other_engine(m: Metric<Option<(String, f64)>>) -> Metric<(String, u32)> {
    m?.map_or_else(
        || neutral("no other engine reported"),
        |(t, v)| Ok((t, v.round() as u32)),
    )
}

/// Preenche `encoder`, `decoder` e `other_engine` a partir das engines PDH do adaptador (e
/// serve de fallback para `usage` quando o driver AMD não informou).
fn apply_pdh_engines(g: &mut Gpu, used: &Metric<AdapterUse>) {
    let pct = |v: f64| v.round() as u32;
    let video = |f: fn(&AdapterUse) -> Option<f64>, kind: &str| -> Metric<u32> {
        let u = used.as_ref().map_err(Clone::clone)?;
        f(u).map(pct)
            .map_or_else(|| neutral(format!("no video {kind} engine reported")), Ok)
    };
    if g.usage.is_err()
        && let Ok(u) = used
    {
        g.usage = Ok(pct(u.usage));
    }
    g.unified_video = used.as_ref().is_ok_and(|u| u.unified_video);
    g.encoder = video(|u| u.encode, "encode");
    g.decoder = video(|u| u.decode, "decode");
    g.other_engine = other_engine(used.as_ref().map(|u| u.other.clone()).map_err(Clone::clone));
    g.other_engine_2 = other_engine(
        used.as_ref()
            .map(|u| u.other_second.clone())
            .map_err(Clone::clone),
    );
}

/// GPU sem NVML: uso, encode e decode pelas engines; o resto com o motivo (`no_nvml`).
fn dxgi_gpu(why: &Missing, used: &Metric<AdapterUse>) -> Gpu {
    let pct = |v: f64| v.round() as u32;
    let mut g = missing_gpu(0, why);
    g.no_nvml = Some(why.clone());
    g.usage = used.as_ref().map(|u| pct(u.usage)).map_err(Clone::clone);
    apply_pdh_engines(&mut g, used);
    g
}

/// How long the enforced power limit is reused (it only changes by a user action).
const POWER_LIMIT_EVERY: Duration = Duration::from_secs(15);
/// Minimum time between fan reads: the four driver calls of two fans cost as much as everything
/// else read from NVML in a tick, and a fan takes seconds to change speed.
const FANS_EVERY: Duration = Duration::from_millis(1900);
/// The thermal margin is the distance from the core temperature to a fixed limit, and the most
/// expensive NVML read of the tick (0.5 ms): read again when the temperature changes, or after
/// this long.
const MARGIN_EVERY: Duration = Duration::from_secs(5);

/// NVML fields fixed while the device is present (slowdown threshold, fan count, max clocks),
/// read once per GPU, plus the enforced power limit, refreshed every `POWER_LIMIT_EVERY`. Only
/// successful reads are kept (an error is read again next time); cleared when the inventory
/// changes.
#[derive(Default)]
struct NvmlCache {
    temp_slowdown: Option<u32>,
    num_fans: Option<u32>,
    /// Core temperature, time and value of the last thermal margin read.
    margin: Option<(u32, Instant, Metric<i32>)>,
    /// Last fan read (an error too), reused for `FANS_EVERY`.
    fans: Option<(Metric<Vec<Fan>>, Instant)>,
    /// Graphics, SM, memory, video.
    max_clocks: [Option<u32>; 4],
    power_limit: Option<(u32, Instant)>,
}

fn cached<T: Copy, E>(slot: &mut Option<T>, read: impl FnOnce() -> Result<T, E>) -> Result<T, E> {
    if let Some(v) = *slot {
        return Ok(v);
    }
    let v = read()?;
    *slot = Some(v);
    Ok(v)
}

/// Leituras do NVML de uma GPU (os campos fixos e a VRAM do PDH são preenchidos por quem chama).
fn read_device(nvml: &Nvml, index: u32, margin: Option<&NvmlMargin>, cache: &mut NvmlCache) -> Gpu {
    let d = match nvml.device_by_index(index) {
        Ok(d) => d,
        Err(e) => return failed_gpu(index, format!("NVML device_by_index: {e}")),
    };
    // O máximo (clock) e o limite (potência) podem não ter suporte (GPUs móveis): o valor atual
    // continua valendo, com 0 = "não informado" (a interface mostra só o atual).
    let max_clocks = &mut cache.max_clocks;
    let mut clock = |c: Clock, i: usize| -> Metric<(u32, u32)> {
        let cur = nv(d.clock_info(c))?;
        Ok((
            cur,
            cached(&mut max_clocks[i], || d.max_clock_info(c)).unwrap_or(0),
        ))
    };
    let clock_graphics = clock(Clock::Graphics, 0);
    let clock_sm = clock(Clock::SM, 1);
    let clock_mem = clock(Clock::Memory, 2);
    let clock_video = clock(Clock::Video, 3);
    let temp_slowdown = nv(cached(&mut cache.temp_slowdown, || {
        d.temperature_threshold(TemperatureThreshold::Slowdown)
    }));
    let power = nv(d.power_usage()).map(|p| {
        let l = match cache.power_limit {
            Some((l, at)) if at.elapsed() < POWER_LIMIT_EVERY => l,
            _ => {
                let l = d.enforced_power_limit().ok();
                cache.power_limit = l.map(|l| (l, Instant::now()));
                l.unwrap_or(0)
            }
        };
        (f64::from(p) / 1000.0, f64::from(l) / 1000.0)
    });
    let fans = match &cache.fans {
        Some((fans, at)) if at.elapsed() < FANS_EVERY => fans.clone(),
        _ => {
            let fans = read_fans(&d, &mut cache.num_fans);
            cache.fans = Some((fans.clone(), Instant::now()));
            fans
        }
    };
    let util = nv(d.utilization_rates());
    let temp = nv(d.temperature(TemperatureSensor::Gpu));
    let temp_margin = match (&cache.margin, &temp) {
        (Some((at_temp, at, m)), Ok(t)) if at_temp == t && at.elapsed() < MARGIN_EVERY => m.clone(),
        _ => {
            let m = margin.map_or_else(|| neutral("not supported by NVML"), |m| m.read(&d));
            cache.margin = temp.as_ref().ok().map(|&t| (t, Instant::now(), m.clone()));
            m
        }
    };
    Gpu {
        index,
        no_nvml: None,
        power_is_apu: false,
        name: fail(""),
        driver: fail(""),
        vbios: fail(""),
        usage: util.clone().map(|u| u.gpu),
        mem_activity: util.map(|u| u.memory),
        dedicated: fail(""),
        shared: fail(""),
        physical: nv(d.memory_info()).map(|m| [m.used, m.free, m.reserved, m.total]),
        temp,
        temp_slowdown,
        temp_margin,
        clock_graphics,
        clock_sm,
        clock_mem,
        clock_video,
        power,
        fans,
        pcie_link: nv(d.current_pcie_link_gen())
            .and_then(|g| Ok((g, nv(d.current_pcie_link_width())?))),
        encoder: nv(d.encoder_utilization()).map(|u| u.utilization),
        decoder: nv(d.decoder_utilization()).map(|u| u.utilization),
        unified_video: false,
        other_engine: fail(""),
        other_engine_2: neutral("no other engine reported"),
        pstate: nv(d.performance_state()).map(|p| p.as_c()),
        throttle: nv(d.current_throttle_reasons()).map(throttle_names),
    }
}

fn read_fans(d: &Device<'_>, num_fans: &mut Option<u32>) -> Metric<Vec<Fan>> {
    let n = nv(cached(num_fans, || d.num_fans()))?;
    Ok((0..n)
        .map(|i| Fan {
            percent: nv(d.fan_speed(i)),
            rpm: match nv(d.fan_speed_rpm(i)) {
                Ok(0) => neutral("stopped"),
                r => r,
            },
        })
        .collect())
}

fn failed_gpu(index: u32, cause: impl Into<Reason>) -> Gpu {
    missing_gpu(index, &Missing::Fail(cause.into()))
}

/// GPU com todos os campos ausentes pelo mesmo motivo.
fn missing_gpu(index: u32, m: &Missing) -> Gpu {
    Gpu {
        index,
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
        throttle: Err(m.clone()),
    }
}

/// PCIe TX/RX (thread lenta; cada leitura leva ~23 ms), VRAM/shared por categoria e processos.
pub struct GpuSlowCollector {
    nvml: SharedNvml,
    inv: GpuInventory,
    vram: VramCollector,
    /// Engines por processo: consulta aberta só com a aba GPU visível.
    engines: EngineCollector,
    /// Última leitura de PCIe por GPU: (instante, TX, RX).
    pcie: HashMap<u32, (Instant, Metric<u64>, Metric<u64>)>,
}

/// Intervalo mínimo entre leituras de PCIe (o piso da thread lenta).
const PCIE_EVERY: std::time::Duration = std::time::Duration::from_millis(1900);

impl GpuSlowCollector {
    pub fn new(nvml: SharedNvml) -> Self {
        let inv = GpuInventory::new(nvml.as_ref(), None);
        Self {
            nvml,
            inv,
            vram: VramCollector::new(),
            engines: EngineCollector::new(),
            pcie: HashMap::new(),
        }
    }

    /// Prepara o coletor de engines conforme a visibilidade da aba GPU. Devolve `true` apenas se
    /// houve coleta de aquecimento bem-sucedida.
    pub fn prepare_engines(&mut self, visible: bool) -> bool {
        self.engines.prepare(visible)
    }

    /// `detail`: aba GPU visível (lista de processos por GPU, com as engines coletadas aqui).
    /// `names`: PID → nome (da lista de processos, quando já coletada; senão o Toolhelp).
    pub fn read(
        &mut self,
        detail: bool,
        names: Option<&HashMap<u32, &str>>,
    ) -> Metric<Vec<GpuSlow>> {
        // Como no coletor rápido: lista vazia procura de novo.
        match self.inv.ensure_ready(self.nvml.as_ref(), None) {
            Ok(true) => self.pcie.clear(),
            Ok(false) => {}
            Err(m) => return Err(m),
        }
        // Uma coleta PDH por ciclo, para todas as GPUs (a VRAM e o detalhe leem dela).
        let collected = self.vram.begin_cycle();
        let prefixes = self.inv.prefixes();
        let engines_per_gpu: Option<Metric<Vec<Engines>>> =
            detail.then(|| self.engines.read_per_gpu(&prefixes));
        let Self {
            nvml,
            inv,
            vram,
            pcie,
            ..
        } = self;
        let mut out = Vec::new();
        let mut lost_any = false;
        for (pos, s) in inv.gpus.iter().enumerate() {
            let index = pos as u32;
            let device = match (&s.source, nvml.as_ref()) {
                (Source::Nvml(i), Ok(n)) => Some(nv(n.device_by_index(*i))),
                (Source::Nvml(_), Err(e)) => Some(fail(e.clone())),
                (Source::Amd(_) | Source::Dxgi(..), _) => None,
            };
            let gpu_engines = engines_per_gpu
                .as_ref()
                .map(|m| m.as_ref().map(|v| &v[pos]));
            let mem =
                vram.read_adapter(&s.adapter, s.total.clone(), &collected, gpu_engines, names);
            lost_any |= mem.lost_adapter;
            // PCIe custa ~23 ms por sentido: no máximo a cada `PCIE_EVERY`, mesmo quando abrir
            // uma aba acorda a thread lenta antes da hora. KB/s → bytes/s.
            let (pcie_tx, pcie_rx) = match (&device, &s.source) {
                (Some(Ok(d)), _) => {
                    let fresh = pcie
                        .get(&index)
                        .filter(|(t, ..)| t.elapsed() < PCIE_EVERY)
                        .map(|(_, tx, rx)| (tx.clone(), rx.clone()));
                    fresh.unwrap_or_else(|| {
                        let tx = nv(d.pcie_throughput(PcieUtilCounter::Send))
                            .map(|k| u64::from(k) * 1024);
                        let rx = nv(d.pcie_throughput(PcieUtilCounter::Receive))
                            .map(|k| u64::from(k) * 1024);
                        pcie.insert(index, (Instant::now(), tx.clone(), rx.clone()));
                        (tx, rx)
                    })
                }
                (Some(Err(e)), _) => (Err(e.clone()), Err(e.clone())),
                (None, Source::Amd(_)) => (neutral(AMD_NO_PCIE_BW), neutral(AMD_NO_PCIE_BW)),
                (None, Source::Dxgi(a, _)) if a.vendor == AMD_VENDOR => {
                    (neutral(AMD_NO_PCIE_BW), neutral(AMD_NO_PCIE_BW))
                }
                (None, Source::Dxgi(_, why)) => (Err(why.clone()), Err(why.clone())),
                (None, Source::Nvml(_)) => {
                    (fail("NVML device missing"), fail("NVML device missing"))
                }
            };
            out.push(GpuSlow {
                index,
                pcie_tx,
                pcie_rx,
                vram: mem.dedicated,
                shared: mem.shared,
                procs: mem.procs.map(std::sync::Arc::new),
            });
        }
        // Como no coletor rápido: LUID trocado ou associação anterior em falha.
        if self.inv.maybe_rematch(self.nvml.as_ref(), None, lost_any) {
            self.pcie.clear();
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn adapter(device: u32, subsys: u32, low: u32) -> Adapter {
        Adapter {
            vendor: 0x10DE,
            device,
            subsys,
            luid_high: 0,
            luid_low: low,
            shared_total: 0,
            dedicated_total: 0,
            name: String::new(),
            driver: None,
            software: false,
        }
    }

    /// Adaptadores sem NVML: os de outros fabricantes (neutro), NVIDIA fora do NVML ou com o
    /// NVML em falha (falha); software, Microsoft e LUID repetido ficam de fora.
    #[test]
    fn adaptadores_sem_nvml() {
        let amd = Adapter {
            vendor: 0x1002,
            ..adapter(0x744C, 0, 3)
        };
        let warp = Adapter {
            vendor: MICROSOFT,
            software: true,
            ..adapter(0x8C, 0, 4)
        };
        let rtx = adapter(0x2C05, 1, 1);
        let list = [rtx, amd.clone(), amd.clone(), warp];
        let rtx_id = Some((0x2C05 << 16) | NVIDIA);
        let only = dxgi_only(&list, Ok(&[rtx_id]));
        assert_eq!(only.len(), 1);
        assert_eq!(only[0].0, amd);
        assert_eq!(only[0].1, Missing::Neutral(NO_NVML.into()));
        // PCI desconhecido no NVML: a NVIDIA continua com ele.
        assert_eq!(dxgi_only(&list, Ok(&[None])).len(), 1);
        // NVIDIA que o NVML não lista.
        let other = dxgi_only(&list, Ok(&[]));
        assert_eq!(
            other[0].1,
            Missing::Fail("NVIDIA GPU not listed by NVML".into())
        );
        // NVML em falha: a NVIDIA entra pelo DXGI com a causa.
        let down = dxgi_only(&list, Err("NVML: driver not loaded"));
        assert_eq!(down.len(), 2);
        assert_eq!(down[0].1, Missing::Fail("NVML: driver not loaded".into()));
    }

    /// Caminho sem NVML validado na própria NVIDIA: com o NVML "em falha", a GPU entra pelo DXGI
    /// e as leituras batem com as do NVML lado a lado (VRAM = mesmo contador; uso pelas engines
    /// perto do uso do NVML). Rodar parado e com carga (`fps_probe` ou um jogo) para ver o uso.
    #[test]
    #[ignore = "hardware: GPU NVIDIA com NVML; ~12 s"]
    fn sem_nvml_bate_com_o_nvml() {
        let real: SharedNvml = std::sync::Arc::new(init_nvml());
        assert!(real.is_ok(), "NVML: {:?}", real.as_ref().as_ref().err());
        let mut with = GpuCollector::new(real);
        let mut without = GpuCollector::new(std::sync::Arc::new(Err("NVML: forced".into())));
        let mut slow = GpuSlowCollector::new(std::sync::Arc::new(Err("NVML: forced".into())));
        let mut diffs = Vec::new();
        for i in 0..12 {
            std::thread::sleep(std::time::Duration::from_secs(1));
            let a = with.read().expect("com NVML");
            let b = without.read().expect("sem NVML");
            let s = slow.read(true, None).expect("lenta sem NVML");
            let (a, b) = (&a[0], &b[0]);
            assert!(a.no_nvml.is_none());
            assert_eq!(b.no_nvml, Some(Missing::Fail("NVML: forced".into())));
            assert!(b.temp.is_err() && s[0].pcie_tx.is_err());
            let (va, vb) = (
                a.dedicated.clone().expect("VRAM"),
                b.dedicated.clone().expect("VRAM"),
            );
            println!(
                "{i:2}: uso NVML {:?} / engines {:?} · temp {:?} (slowdown {:?}, margin {:?}) · enc {:?}/{:?} · dec {:?}/{:?} · VRAM {} / {} MB · total {} / {} MB",
                a.usage,
                b.usage,
                a.temp,
                a.temp_slowdown,
                a.temp_margin,
                a.encoder,
                b.encoder,
                a.decoder,
                b.decoder,
                va.0 >> 20,
                vb.0 >> 20,
                va.1 >> 20,
                vb.1 >> 20
            );
            // Mesma VRAM (mesmo contador do PDH), com folga para a coleta em instantes diferentes.
            assert!(va.0.abs_diff(vb.0) < 64 << 20, "VRAM {va:?} x {vb:?}");
            // Total: o do DXGI (DedicatedVideoMemory) e o do NVML diferem pela reserva do driver.
            assert!(
                vb.1 > va.1 * 9 / 10 && vb.1 <= va.1,
                "total {va:?} x {vb:?}"
            );
            if i >= 1 {
                let u = b.usage.clone().expect("uso pelas engines");
                diffs.push(f64::from(a.usage.clone().expect("uso NVML")) - f64::from(u));
            }
            if i >= 2 {
                let v = s[0].vram.as_ref().expect("VRAM por categoria");
                assert!(v.used > 0);
                assert!(s[0].procs.as_ref().expect("aba GPU").is_ok());
            }
        }
        assert!(
            without.inv.gpus[0]
                .name
                .as_ref()
                .is_ok_and(|n| n.contains("NVIDIA"))
        );
        assert!(without.inv.gpus[0].driver.is_ok());
        let mean = diffs.iter().map(|d| d.abs()).sum::<f64>() / diffs.len() as f64;
        println!("diferença média do uso: {mean:.1} pontos");
        assert!(mean < 15.0, "uso pelas engines longe do NVML: {diffs:?}");
    }

    #[test]
    fn versao_do_driver() {
        let v: i64 = (32 << 48) | (15 << 16) | 8180;
        assert_eq!(driver_version(v), "32.0.15.8180");
    }

    #[test]
    fn associa_pelo_pci() {
        let list = [adapter(0x2C05, 1, 0xDBF2), adapter(0x1234, 1, 0x110D2)];
        let a = match_adapter(&list, (0x2C05 << 16) | 0x10DE, Some(1)).expect("achou");
        assert_eq!(a.luid_low, 0xDBF2);
        assert!(match_adapter(&list, (0x9999 << 16) | 0x10DE, None).is_err());
        let twins = [adapter(0x2C05, 1, 1), adapter(0x2C05, 1, 2)];
        assert!(matches!(
            match_adapter(&twins, (0x2C05 << 16) | 0x10DE, Some(1)),
            Err(Missing::Neutral(_))
        ));
        // Mesmo LUID repetido (o DXGI lista o adaptador mais de uma vez) é um adaptador só.
        let dup = [adapter(0x2C05, 1, 7), adapter(0x2C05, 1, 7)];
        let a = match_adapter(&dup, (0x2C05 << 16) | 0x10DE, None).expect("um adaptador");
        assert_eq!(a.luid_low, 7);
        // Dois LUIDs diferentes (com repetição fora de ordem) continuam ambíguos: neutro.
        let two = [
            adapter(0x2C05, 1, 7),
            adapter(0x2C05, 1, 8),
            adapter(0x2C05, 1, 7),
        ];
        assert!(matches!(
            match_adapter(&two, (0x2C05 << 16) | 0x10DE, None),
            Err(Missing::Neutral(_))
        ));
    }

    /// Só a falha "sem instância do PDH" (LUID trocado) refaz a associação.
    #[test]
    fn luid_perdido_so_pela_falha_do_pdh() {
        assert!(lost_adapter::<u64>(&fail(NO_PDH_INSTANCE)));
        assert!(!lost_adapter::<u64>(&fail("NVML: unknown error")));
        assert!(!lost_adapter::<u64>(&neutral("several identical GPUs")));
        assert!(!lost_adapter(&Ok(1u64)));
    }

    #[test]
    fn instancia_pdh_pelo_luid() {
        let p = luid_prefix(0, 0xDBF2);
        assert_eq!(p, "luid_0x00000000_0x0000dbf2_phys_");
        let items = vec![
            ("luid_0x00000000_0x0000DBF2_phys_0".to_string(), 100.0),
            ("luid_0x00000000_0x000110D2_phys_0".to_string(), 7.0),
        ];
        assert_eq!(sum_for(&items, &p), Some(100.0));
        assert_eq!(sum_for(&items, &luid_prefix(0, 1)), None);
    }

    #[test]
    fn politica_de_reassociacao_do_inventario() {
        assert!(!should_rematch(false, false, REMATCH_EVERY));
        assert!(!should_rematch(
            true,
            false,
            REMATCH_EVERY - std::time::Duration::from_secs(1)
        ));
        assert!(should_rematch(true, false, REMATCH_EVERY));
        assert!(should_rematch(false, true, REMATCH_EVERY));
    }

    #[test]
    fn nomes_de_throttling() {
        let r = ThrottleReasons::GPU_IDLE | ThrottleReasons::SW_POWER_CAP;
        assert_eq!(throttle_names(r), vec!["idle", "power cap"]);
        assert!(throttle_names(ThrottleReasons::NONE).is_empty());
    }

    #[test]
    fn nvml_margin_version_and_decoding() {
        assert_eq!(NVML_MARGIN_TEMP_V1, 0x0100_0008);
        assert_eq!(decode_nvml_margin(NVML_SUCCESS, 34), Ok(34));
        assert_eq!(decode_nvml_margin(NVML_SUCCESS, -2), Ok(-2));
        assert!(matches!(
            decode_nvml_margin(NVML_ERROR_NOT_SUPPORTED, 0),
            Err(Missing::Neutral(_))
        ));
        assert!(matches!(decode_nvml_margin(99, 0), Err(Missing::Fail(_))));
    }
}
