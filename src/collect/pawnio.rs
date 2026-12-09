//! Sensores da CPU pelo PawnIO, com os módulos oficiais do PawnIO.Modules (LGPL-2.1, arquivos
//! separados em `modules/`):
//!
//! - AMD (`AMDFamily17`): Tctl, temperatura por CCD e potência do pacote. Registradores conforme
//!   o AMD PPR (mesma lógica do LibreHardwareMonitor), validados no Zen 3 (5700X3D) na Etapa 0.
//! - Intel (`IntelMSR`): temperatura do pacote (`IA32_PACKAGE_THERM_STATUS`) e de cada núcleo
//!   (`IA32_THERM_STATUS`, lido com a thread presa no núcleo) a partir do TjMax
//!   (`MSR_TEMPERATURE_TARGET`), e potência do pacote pelo RAPL (Intel SDM vol. 4).
//!
//! `PawnIOLib.dll` por caminho absoluto (`InstallLocation` do registro); o módulo vem de
//! `<pasta do exe>\modules\` (o `build.rs` copia para lá na compilação).

use std::ffi::CStr;
use std::os::windows::io::{AsRawHandle, OwnedHandle};
use std::path::PathBuf;
use std::time::Instant;

use windows::Win32::Foundation::{
    ERROR_ACCESS_DENIED, FreeLibrary, HANDLE, HMODULE, WAIT_ABANDONED, WAIT_FAILED, WAIT_OBJECT_0,
};
use windows::Win32::Security::SECURITY_ATTRIBUTES;
use windows::Win32::System::LibraryLoader::{
    GetProcAddress, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
};
use windows::Win32::System::SystemInformation::GROUP_AFFINITY;
use windows::Win32::System::Threading::{
    CreateMutexW, GetCurrentThread, MUTEX_MODIFY_STATE, OpenMutexW, ReleaseMutex,
    SYNCHRONIZATION_ACCESS_RIGHTS, SYNCHRONIZATION_SYNCHRONIZE, SetThreadGroupAffinity,
    WaitForSingleObject,
};
use windows::core::{HRESULT, PCSTR, PCWSTR, w};

use super::cpu::{Pin, read_topology_info};
use crate::model::{CpuSensors, Metric, fail, neutral};
use crate::win::{SecurityDescriptor, own, wide};

type FnOpen = unsafe extern "system" fn(*mut HANDLE) -> HRESULT;
type FnLoad = unsafe extern "system" fn(HANDLE, *const u8, usize) -> HRESULT;
type FnExec = unsafe extern "system" fn(
    HANDLE,
    PCSTR,
    *const u64,
    usize,
    *mut u64,
    usize,
    *mut usize,
) -> HRESULT;
type FnClose = unsafe extern "system" fn(HANDLE) -> HRESULT;

const SMN_THM_TCON_CUR_TMP: u32 = 0x0005_9800;
const MSR_PWR_UNIT: u64 = 0xC001_0299;
const MSR_PKG_ENERGY_STAT: u64 = 0xC001_029B;
const AMD_MODULE: &str = "AMDFamily17.bin";

const INTEL_MODULE: &str = "IntelMSR.bin";
const IA32_THERM_STATUS: u64 = 0x19C;
const MSR_TEMPERATURE_TARGET: u64 = 0x1A2;
const IA32_PACKAGE_THERM_STATUS: u64 = 0x1B1;
const MSR_RAPL_POWER_UNIT: u64 = 0x606;
const MSR_PKG_ENERGY_STATUS: u64 = 0x611;
/// TjMax quando o `MSR_TEMPERATURE_TARGET` não informa (mesmo padrão do LibreHardwareMonitor).
const TJMAX_DEFAULT: f64 = 100.0;
/// Espera máxima pelo mutex `Access_PCI` (outro monitor lendo o SMN).
const PCI_WAIT_MS: u32 = 100;

/// Suporte a sensores de CCD por família/modelo AMD. Só entra o que foi conferido em hardware.
#[derive(Debug, PartialEq, Eq)]
enum CcdSupport {
    /// Endereço SMN do CCD1 (os demais em +4) e quantidade de CCDs.
    Validated { base: u32, count: u32 },
    /// APU monolítica validada em hardware (die único, sem chiplets/CCDs).
    MonolithicApu,
    /// Família ainda não validada em hardware real.
    Unvalidated,
}

fn cpu_support(family: u32, model: u32) -> Option<CcdSupport> {
    match (family, model) {
        // Zen 3 Vermeer (Ryzen 5000 desktop): validado no 5700X3D (19h, modelo 21h).
        (0x19, 0x20..=0x2F) => Some(CcdSupport::Validated {
            base: 0x0005_9954,
            count: 2,
        }),
        // Zen 3+ Rembrandt / Rembrandt-R (Ryzen 6000/7035 mobile APU): validado no 7735HS
        // (19h, modelo 44h); Tctl e potência validados, die monolítico sem sensores de CCD.
        (0x19, 0x40..=0x4F) => Some(CcdSupport::MonolithicApu),
        // Tctl e potência pelo mesmo caminho em 17h-1Ah; CCD muda entre gerações.
        (0x17..=0x1A, _) => Some(CcdSupport::Unvalidated),
        _ => None,
    }
}

/// Tctl em °C: bits 31:21 em passos de 0,125 °C; com o bit 19 a escala começa em -49 °C.
fn tctl_from_raw(raw: u32) -> f64 {
    let t = f64::from(raw >> 21) * 0.125;
    if raw & (1 << 19) != 0 { t - 49.0 } else { t }
}

/// CCD: bit 11 = válido; bits 10:0 em passos de 0,125 °C a partir de -49 °C.
fn ccd_from_raw(raw: u32) -> Option<f64> {
    (raw & (1 << 11) != 0).then(|| f64::from(raw & 0x7FF) * 0.125 - 49.0)
}

/// TjMax em °C: bits 23:16 do `MSR_TEMPERATURE_TARGET` (zero = não informado).
fn tjmax_from_raw(raw: u64) -> f64 {
    match (raw >> 16) & 0xFF {
        0 => TJMAX_DEFAULT,
        t => t as f64,
    }
}

/// Temperatura de `IA32_THERM_STATUS`/`IA32_PACKAGE_THERM_STATUS`: bits 22:16 = graus abaixo
/// do TjMax. No do núcleo, o bit 31 diz se a leitura é válida (o do pacote não tem esse bit).
fn intel_temp(raw: u64, tjmax: f64, needs_valid: bool) -> Option<f64> {
    (!needs_valid || raw & (1 << 31) != 0).then_some(tjmax - ((raw >> 16) & 0x7F) as f64)
}

/// Joules por contagem do RAPL e da AMD: bits 12:8 da unidade de energia (1 / 2^ESU).
fn joules_per_count(unit: u64) -> f64 {
    1.0 / f64::from(1u32 << ((unit >> 8) & 0x1F))
}

/// Sensores térmicos do CPUID 6 (EAX bit 0 = DTS por núcleo, bit 6 = sensor do pacote).
fn intel_thermal_features() -> (bool, bool) {
    use std::arch::x86_64::__cpuid;
    if __cpuid(0).eax < 6 {
        return (false, false);
    }
    let eax = __cpuid(6).eax;
    (eax & 1 != 0, eax & (1 << 6) != 0)
}

/// Afinidade da thread trocada para um lógico; a original volta no Drop. O MSR é lido no
/// processador em que a chamada ao driver roda: cada núcleo exige a thread nele.
struct Pinned {
    previous: GROUP_AFFINITY,
}

impl Pinned {
    fn to(p: Pin) -> Result<Self, String> {
        let ga = GROUP_AFFINITY {
            Mask: p.mask as usize,
            Group: p.group,
            Reserved: [0; 3],
        };
        let mut previous = GROUP_AFFINITY::default();
        // SAFETY: pseudo-handle da própria thread; estruturas locais.
        unsafe {
            SetThreadGroupAffinity(GetCurrentThread(), &raw const ga, Some(&raw mut previous))
        }
        .ok()
        .map_err(|e| format!("thread affinity (group {}): {e}", p.group))?;
        Ok(Self { previous })
    }
}

impl Drop for Pinned {
    fn drop(&mut self) {
        // SAFETY: devolve a afinidade lida na troca.
        unsafe {
            let _ = SetThreadGroupAffinity(GetCurrentThread(), &raw const self.previous, None);
        }
    }
}

/// (fabricante, família, modelo) pelo CPUID.
fn cpu_id() -> (String, u32, u32) {
    use std::arch::x86_64::__cpuid;
    let r0 = __cpuid(0);
    let vendor: Vec<u8> = [r0.ebx, r0.edx, r0.ecx]
        .iter()
        .flat_map(|v| v.to_le_bytes())
        .collect();
    let r = __cpuid(1);
    let base = (r.eax >> 8) & 0xF;
    let family = if base == 0xF {
        base + ((r.eax >> 20) & 0xFF)
    } else {
        base
    };
    let model = if base == 0x6 || base == 0xF {
        ((r.eax >> 4) & 0xF) | ((r.eax >> 12) & 0xF0)
    } else {
        (r.eax >> 4) & 0xF
    };
    (String::from_utf8_lossy(&vendor).into_owned(), family, model)
}

/// Handle do executor do PawnIO; fecha com `pawnio_close` no Drop.
struct Executor {
    handle: HANDLE,
    close: FnClose,
}

impl Drop for Executor {
    fn drop(&mut self) {
        // SAFETY: handle obtido com `pawnio_open` e fechado uma única vez.
        unsafe {
            let _ = (self.close)(self.handle);
        }
    }
}

// SAFETY: o executor só é usado pela thread que possui o coletor (sem acesso simultâneo).
unsafe impl Send for Executor {}

struct PawnIo {
    exec_fn: FnExec,
    /// `Global\Access_PCI` (só para o SMN da AMD).
    pci_mutex: Option<OwnedHandle>,
    executor: Executor,
    /// Por último: a DLL só é liberada depois do `pawnio_close` do executor.
    _lib: Library,
}

/// `PawnIOLib.dll` carregada; `FreeLibrary` no Drop (também nos caminhos de erro de `open`).
struct Library(HMODULE);

impl Drop for Library {
    fn drop(&mut self) {
        // SAFETY: módulo carregado por LoadLibraryExW; nenhum ponteiro de função dele é usado
        // depois daqui (o executor, declarado depois na função e antes na struct, já fechou).
        unsafe {
            let _ = FreeLibrary(self.0);
        }
    }
}

// SAFETY: o módulo pode ser liberado de qualquer thread.
unsafe impl Send for Library {}

/// Guarda do mutex `Access_PCI`: libera no Drop.
struct PciLock<'a>(&'a OwnedHandle);

impl Drop for PciLock<'_> {
    fn drop(&mut self) {
        // SAFETY: o mutex foi adquirido por esta thread em `PawnIo::lock`.
        unsafe {
            let _ = ReleaseMutex(HANDLE(self.0.as_raw_handle()));
        }
    }
}

impl PawnIo {
    /// `name`: nome do módulo para as mensagens; `pci`: abrir o mutex `Access_PCI` (SMN).
    fn open(module: &[u8], name: &str, pci: bool) -> Result<Self, String> {
        let dll = install_dir()?.join("PawnIOLib.dll");
        // Carregada no processo elevado: só de uma pasta que ninguém sem elevação altera (um
        // PawnIO instalado numa pasta do usuário viraria código do usuário rodando elevado).
        crate::install::trusted_file(&dll)?;
        let dll_w = wide(&dll.to_string_lossy());
        #[expect(
            clippy::disallowed_methods,
            reason = "caminho absoluto conferido por trusted_file, busca restrita"
        )]
        // SAFETY: caminho absoluto terminado em zero; busca restrita à pasta da DLL e System32.
        // `Library` libera a DLL quando `PawnIo` (ou um erro abaixo) a solta.
        let lib = unsafe {
            LoadLibraryExW(
                PCWSTR(dll_w.as_ptr()),
                None,
                LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32,
            )
        }
        .map_err(|e| format!("PawnIOLib.dll at {}: {e}", dll.display()))?;
        let library = Library(lib);
        let sym = |name: &CStr| {
            // SAFETY: `lib` é válido; o nome é uma string C estática.
            unsafe { GetProcAddress(lib, PCSTR(name.as_ptr().cast())) }
                .ok_or_else(|| format!("PawnIOLib.dll has no {name:?}"))
        };
        type Raw = unsafe extern "system" fn() -> isize;
        // SAFETY: assinaturas conforme PawnIOLib.h (HRESULT STDAPICALLTYPE).
        let (open, load, exec_fn, close) = unsafe {
            (
                std::mem::transmute::<Raw, FnOpen>(sym(c"pawnio_open")?),
                std::mem::transmute::<Raw, FnLoad>(sym(c"pawnio_load")?),
                std::mem::transmute::<Raw, FnExec>(sym(c"pawnio_execute")?),
                std::mem::transmute::<Raw, FnClose>(sym(c"pawnio_close")?),
            )
        };
        let mut handle = HANDLE::default();
        // SAFETY: ponteiro válido para HANDLE.
        unsafe { open(&raw mut handle) }
            .ok()
            .map_err(|e| format!("pawnio_open (driver loaded? elevated?): {e}"))?;
        let executor = Executor { handle, close };
        // SAFETY: `module` vive durante a chamada; o driver copia o blob.
        unsafe { load(executor.handle, module.as_ptr(), module.len()) }
            .ok()
            .map_err(|e| format!("pawnio_load({name}): {e}"))?;
        Ok(Self {
            exec_fn,
            pci_mutex: if pci { Some(open_pci_mutex()?) } else { None },
            executor,
            _lib: library,
        })
    }

    fn call(&self, name: &CStr, arg: u64) -> Result<u64, String> {
        let input = [arg];
        let mut out = [0u64; 1];
        let mut written = 0usize;
        // SAFETY: buffers locais com os tamanhos informados.
        let hr = unsafe {
            (self.exec_fn)(
                self.executor.handle,
                PCSTR(name.as_ptr().cast()),
                input.as_ptr(),
                input.len(),
                out.as_mut_ptr(),
                out.len(),
                &raw mut written,
            )
        };
        if hr.is_err() {
            return Err(format!("{name:?}({arg:#x}): {hr}"));
        }
        // Sucesso sem valor escrito não pode virar "0" silencioso.
        if written < 1 {
            return Err(format!("{name:?}({arg:#x}): no value returned"));
        }
        Ok(out[0])
    }

    /// Mutex global que os monitores (HWiNFO, LHM, ...) usam para não intercalar os acessos de
    /// índice/dado do SMN.
    fn lock(&self) -> Result<PciLock<'_>, String> {
        let mutex = self
            .pci_mutex
            .as_ref()
            .ok_or("Access_PCI mutex not opened")?;
        // SAFETY: handle de mutex válido.
        let w = unsafe { WaitForSingleObject(HANDLE(mutex.as_raw_handle()), PCI_WAIT_MS) };
        if w == WAIT_OBJECT_0 || w == WAIT_ABANDONED {
            Ok(PciLock(mutex))
        } else if w == WAIT_FAILED {
            Err(format!(
                "Access_PCI: {}",
                windows::core::Error::from_thread()
            ))
        } else {
            Err(format!(
                "Access_PCI held by another monitor ({PCI_WAIT_MS} ms)"
            ))
        }
    }

    /// Leitura SMN com `Access_PCI` já seguro por quem chama (`lock`).
    fn smn_locked(&self, addr: u32) -> Result<u32, String> {
        self.call(c"ioctl_read_smn", u64::from(addr))
            .map(|v| v as u32)
    }

    fn msr(&self, msr: u64) -> Result<u64, String> {
        self.call(c"ioctl_read_msr", msr)
    }
}

/// Abre ou cria `Global\Access_PCI`. Se o wintop for o primeiro a criá-lo, a DACL deixa
/// monitores sem elevação esperar e liberar o mutex (SYNCHRONIZE | MUTEX_MODIFY_STATE para
/// usuários autenticados).
fn open_pci_mutex() -> Result<OwnedHandle, String> {
    // S:(ML;;NW;;;ME): sem o rótulo, o objeto criado por um processo elevado fica com
    // integridade alta e a escrita (MUTEX_MODIFY_STATE) é negada a quem roda em média.
    let sd = SecurityDescriptor::from_sddl(
        "D:(A;;GA;;;SY)(A;;GA;;;BA)(A;;0x100001;;;AU)S:(ML;;NW;;;ME)",
    )
    .map_err(|e| format!("Access_PCI mutex {e}"))?;
    let sa = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: sd.raw().0,
        bInheritHandle: false.into(),
    };
    // SAFETY: atributos válidos enquanto `sd` vive; se o mutex já existir, só é aberto.
    let r = unsafe { CreateMutexW(Some(&raw const sa), false, w!("Global\\Access_PCI")) };
    drop(sd);
    let h = match r {
        Ok(h) => h,
        // Já criado por um serviço (SYSTEM) com DACL restrita: o CreateMutexW pede acesso
        // total; basta esperar e liberar.
        Err(e) if e.code() == ERROR_ACCESS_DENIED.to_hresult() => {
            // SAFETY: nome estático.
            unsafe {
                OpenMutexW(
                    SYNCHRONIZATION_ACCESS_RIGHTS(
                        SYNCHRONIZATION_SYNCHRONIZE.0 | MUTEX_MODIFY_STATE.0,
                    ),
                    false,
                    w!("Global\\Access_PCI"),
                )
            }
            .map_err(|e| format!("Access_PCI mutex: {e}"))?
        }
        Err(e) => return Err(format!("Access_PCI mutex: {e}")),
    };
    // SAFETY: handle válido e sem outro dono.
    Ok(unsafe { own(h) })
}

/// `PawnIOLib.dll` da instalação do PawnIO (para a auditoria do `--check`).
pub fn dll_path() -> Option<PathBuf> {
    install_dir().ok().map(|d| d.join("PawnIOLib.dll"))
}

/// Pasta de instalação do PawnIO pelo registro. Sem fallback fixo: valor ausente, vazio ou
/// relativo é erro (processo elevado não carrega DLL de caminho incerto). Só `REG_SZ` (o que o
/// instalador grava): um `REG_EXPAND_SZ` seria recusado por `win::reg_sz` (o ambiente é herdado
/// de quem abriu o wintop).
fn install_dir() -> Result<PathBuf, String> {
    let raw = crate::win::reg_sz(
        r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\PawnIO",
        "InstallLocation",
    )
    .ok_or_else(|| "PawnIO not installed (InstallLocation missing)".to_string())?;
    let dir = PathBuf::from(raw);
    if !crate::win::is_local_absolute(&dir) {
        return Err(format!(
            "invalid PawnIO InstallLocation: {:?}",
            dir.display()
        ));
    }
    Ok(dir)
}

/// Caminho do módulo: `<pasta do exe>\modules\` (o `build.rs` copia para `target\<perfil>`).
/// Só nos testes (o executável de teste fica na pasta de build do Cargo) vale também a pasta
/// `modules\` do repositório; o binário distribuído nunca procura fora da própria pasta.
fn module_path(module: &str) -> Result<PathBuf, String> {
    let exe = std::env::current_exe().map_err(|e| format!("current_exe: {e}"))?;
    let dir = exe.parent().ok_or("executable has no folder")?;
    let primary = dir.join("modules").join(module);
    if primary.is_file() {
        return Ok(primary);
    }
    #[cfg(test)]
    {
        let dev = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("modules")
            .join(module);
        if dev.is_file() {
            return Ok(dev);
        }
    }
    Err(format!(
        "{module} not found in {} (reinstall wintop from the full zip)",
        dir.join("modules").display()
    ))
}

/// Teto para os módulos (os reais têm ~10 KB).
const MAX_MODULE_BYTES: u64 = 16 << 20;

/// Lê um módulo do PawnIO pelo `userfile` (sem seguir links, junctions intermediárias ou
/// hardlinks, com teto de tamanho — seguro mesmo em pasta portátil gravável pelo usuário).
fn read_module_safe(path: &std::path::Path) -> Result<Vec<u8>, String> {
    crate::userfile::read_file(path, MAX_MODULE_BYTES)
}

/// Núcleos e pacotes da Intel, com o TjMax de cada um (lido na abertura).
struct IntelTopo {
    /// (lógico do núcleo, TjMax).
    cores: Vec<(Pin, f64)>,
    /// (lógico do pacote, TjMax).
    packages: Vec<(Pin, f64)>,
    /// `IA32_PACKAGE_THERM_STATUS` existe (CPUID 6, bit 6).
    package_sensor: bool,
}

enum Kind {
    Amd(CcdSupport),
    Intel(IntelTopo),
}

enum State {
    /// CPU fora dos módulos (estado neutro).
    Unsupported(String),
    Failed(String),
    Ready {
        pio: Box<PawnIo>,
        kind: Kind,
        /// Joules por contagem do contador de energia; `Err` = sem contador (causa).
        joules_per_count: Result<f64, String>,
        /// (instante, contador de energia de 32 bits) da leitura anterior, por pacote.
        last_energy: Vec<Option<(Instant, u32)>>,
    },
}

pub struct PawnIoCollector {
    state: State,
}

impl PawnIoCollector {
    pub fn new() -> Self {
        let (vendor, family, model) = cpu_id();
        let state = match vendor.as_str() {
            "AuthenticAMD" => match cpu_support(family, model) {
                Some(support) => Self::open_amd(support).unwrap_or_else(State::Failed),
                None => State::Unsupported(format!(
                    "CPU not supported (family {family:#x} outside 17h-1Ah)"
                )),
            },
            "GenuineIntel" => match intel_thermal_features() {
                (false, _) => State::Unsupported("CPU has no digital thermal sensor".into()),
                (true, package_sensor) => {
                    Self::open_intel(package_sensor).unwrap_or_else(State::Failed)
                }
            },
            other => State::Unsupported(format!("CPU not supported ({})", other.trim())),
        };
        Self { state }
    }

    fn open_amd(support: CcdSupport) -> Result<State, String> {
        let module = read_module_safe(&module_path(AMD_MODULE)?)?;
        let pio = PawnIo::open(&module, "AMDFamily17", true)?;
        let unit = pio.msr(MSR_PWR_UNIT)?;
        Ok(State::Ready {
            pio: Box::new(pio),
            kind: Kind::Amd(support),
            joules_per_count: Ok(joules_per_count(unit)),
            last_energy: vec![None],
        })
    }

    fn open_intel(package_sensor: bool) -> Result<State, String> {
        let info = read_topology_info()?;
        if info.core_pins.is_empty() || info.package_pins.is_empty() {
            return Err("processor topology has no cores".into());
        }
        let module = read_module_safe(&module_path(INTEL_MODULE)?)?;
        let pio = PawnIo::open(&module, "IntelMSR", false)?;
        // TjMax de cada núcleo e pacote, com a thread nele (pode variar entre soquetes).
        let tjmax = |p: Pin| -> Result<(Pin, f64), String> {
            let _pin = Pinned::to(p)?;
            let t = pio
                .msr(MSR_TEMPERATURE_TARGET)
                .map_or(TJMAX_DEFAULT, tjmax_from_raw);
            Ok((p, t))
        };
        let cores = info
            .core_pins
            .into_iter()
            .map(tjmax)
            .collect::<Result<Vec<_>, _>>()?;
        let packages = info
            .package_pins
            .into_iter()
            .map(tjmax)
            .collect::<Result<Vec<_>, _>>()?;
        // Sem RAPL (anterior ao Sandy Bridge) o MSR não existe: a potência mostra a causa.
        let jpc = pio
            .msr(MSR_RAPL_POWER_UNIT)
            .map(joules_per_count)
            .map_err(|e| format!("RAPL not available: {e}"));
        let n = packages.len();
        Ok(State::Ready {
            pio: Box::new(pio),
            kind: Kind::Intel(IntelTopo {
                cores,
                packages,
                package_sensor,
            }),
            joules_per_count: jpc,
            last_energy: vec![None; n],
        })
    }

    pub fn read(&mut self) -> Metric<CpuSensors> {
        match &mut self.state {
            State::Unsupported(s) => neutral(s.clone()),
            State::Failed(e) => fail(e.clone()),
            State::Ready {
                pio,
                kind: Kind::Amd(support),
                joules_per_count,
                last_energy,
            } => Ok(read_amd(
                &pio.as_ref(),
                support,
                joules_per_count,
                last_energy,
            )),
            State::Ready {
                pio,
                kind: Kind::Intel(topo),
                joules_per_count,
                last_energy,
            } => Ok(read_intel(
                &pio.as_ref(),
                topo,
                joules_per_count,
                last_energy,
            )),
        }
    }
}

trait AmdIo {
    fn with_pci_lock<T>(&self, f: impl FnOnce(&dyn Fn(u32) -> Result<u32, String>) -> T) -> T;
    fn msr(&self, msr: u64) -> Result<u64, String>;
}

impl AmdIo for &PawnIo {
    fn with_pci_lock<T>(&self, f: impl FnOnce(&dyn Fn(u32) -> Result<u32, String>) -> T) -> T {
        // Um `Access_PCI` para todas as leituras SMN da coleta: menos disputa com outros
        // monitores, e Tctl e CCDs ficam coerentes (ou todos lidos, ou a mesma causa).
        let lock = self.lock();
        f(&|addr| {
            lock.as_ref().map_err(Clone::clone)?;
            self.smn_locked(addr)
        })
    }

    fn msr(&self, msr: u64) -> Result<u64, String> {
        (*self).msr(msr)
    }
}

trait IntelIo {
    fn with_pin<T>(
        &self,
        pin: Pin,
        f: impl FnOnce(&dyn Fn(u64) -> Result<u64, String>) -> T,
    ) -> Result<T, String>;
}

impl IntelIo for &PawnIo {
    fn with_pin<T>(
        &self,
        pin: Pin,
        f: impl FnOnce(&dyn Fn(u64) -> Result<u64, String>) -> T,
    ) -> Result<T, String> {
        let _pin = Pinned::to(pin)?;
        Ok(f(&|msr| (*self).msr(msr)))
    }
}

fn read_amd(
    io: &impl AmdIo,
    support: &CcdSupport,
    jpc: &Result<f64, String>,
    last_energy: &mut [Option<(Instant, u32)>],
) -> CpuSensors {
    let (tctl, ccds) = io.with_pci_lock(|smn| {
        let tctl = smn(SMN_THM_TCON_CUR_TMP).map(tctl_from_raw).or_else(fail);
        let ccds = match support {
            CcdSupport::Unvalidated => neutral("not validated on this CPU family"),
            CcdSupport::MonolithicApu => neutral("monolithic APU (no CCD sensors)"),
            CcdSupport::Validated { base, count } => {
                let mut list = Vec::new();
                let mut err = None;
                for c in 0..*count {
                    match smn(*base + c * 4) {
                        Ok(raw) => {
                            if let Some(t) = ccd_from_raw(raw) {
                                list.push((format!("CCD{}", c + 1), t));
                            }
                        }
                        Err(e) => err = Some(format!("CCD{}: {e}", c + 1)),
                    }
                }
                // Um CCD que falhou não some calado: a causa aparece no lugar da lista.
                match (list.is_empty(), err) {
                    (_, Some(e)) => fail(e),
                    (false, None) => Ok(list),
                    (true, None) => fail("no valid CCD sensor"),
                }
            }
        };
        (tctl, ccds)
    });
    let energy = io.msr(MSR_PKG_ENERGY_STAT);
    let package_power = match last_energy.first_mut() {
        Some(last) => power(jpc, last, energy),
        None => fail("no energy counter"),
    };
    CpuSensors::amd(tctl, ccds, package_power)
}

fn read_intel(
    io: &impl IntelIo,
    topo: &IntelTopo,
    jpc: &Result<f64, String>,
    last_energy: &mut [Option<(Instant, u32)>],
) -> CpuSensors {
    let mut zones = Vec::with_capacity(topo.cores.len() + topo.packages.len());
    let mut err = None;
    for (i, &(pin, tjmax)) in topo.cores.iter().enumerate() {
        let raw = io
            .with_pin(pin, |msr| msr(IA32_THERM_STATUS))
            .and_then(|r| r);
        match raw {
            Ok(raw) => {
                if let Some(t) = intel_temp(raw, tjmax, true) {
                    zones.push((format!("Core {i}"), t));
                }
            }
            Err(e) => err = Some(format!("Core {i}: {e}")),
        }
    }
    let multi = topo.packages.len() > 1;
    let mut hottest_pkg: Option<f64> = None;
    let mut pkg_err = None;
    let mut watts_sum: Metric<f64> = Ok(0.0);
    for (p, (&(pin, tjmax), last)) in topo.packages.iter().zip(last_energy).enumerate() {
        let pkg_read = io.with_pin(pin, |msr| {
            let therm = topo.package_sensor.then(|| msr(IA32_PACKAGE_THERM_STATUS));
            let energy = msr(MSR_PKG_ENERGY_STATUS);
            (therm, energy)
        });
        let (therm, energy) = match pkg_read {
            Ok(pair) => pair,
            Err(e) => (topo.package_sensor.then(|| Err(e.clone())), Err(e)),
        };
        if let Some(therm) = therm {
            match therm {
                Ok(raw) => {
                    let t = intel_temp(raw, tjmax, false).unwrap_or(tjmax);
                    hottest_pkg = Some(hottest_pkg.map_or(t, |h| h.max(t)));
                    if multi {
                        zones.push((format!("Package {p}"), t));
                    }
                }
                Err(e) => pkg_err = Some(format!("package {p}: {e}")),
            }
        }
        let w = power(jpc, last, energy);
        watts_sum = match (watts_sum, w) {
            (Ok(a), Ok(b)) => Ok(a + b),
            (Err(e), _) | (_, Err(e)) => Err(e),
        };
    }
    // Leitura principal: o pacote mais quente; sem sensor de pacote, o núcleo mais quente.
    let main = match (pkg_err, hottest_pkg) {
        (Some(e), _) => fail(e),
        (None, Some(t)) => Ok(t),
        (None, None) => zones
            .iter()
            .map(|z| z.1)
            .reduce(f64::max)
            .map_or_else(|| fail("no valid temperature sensor"), Ok),
    };
    let zones = match (zones.is_empty(), err) {
        (_, Some(e)) => fail(e),
        (false, None) => Ok(zones),
        (true, None) => fail("no valid core sensor"),
    };
    let limit = topo
        .packages
        .iter()
        .chain(&topo.cores)
        .map(|p| p.1)
        .reduce(f64::max)
        .unwrap_or(TJMAX_DEFAULT);
    CpuSensors {
        label: "Package",
        zone: "Core",
        limit,
        tctl: main,
        ccds: zones,
        package_power: watts_sum,
    }
}

/// Potência pelo contador de energia de 32 bits (precisa de duas leituras).
fn power(
    jpc: &Result<f64, String>,
    last: &mut Option<(Instant, u32)>,
    energy: Result<u64, String>,
) -> Metric<f64> {
    let jpc = match jpc {
        Ok(j) => *j,
        Err(e) => return fail(e.clone()),
    };
    let raw = match energy {
        Ok(raw) => raw,
        Err(e) => return fail(e),
    };
    let now = (Instant::now(), raw as u32);
    match last.replace(now) {
        None => fail("waiting for a second sample"),
        Some(prev) => {
            watts(prev, now, jpc).map_or_else(|| fail("no time elapsed since the last sample"), Ok)
        }
    }
}

/// Watts entre duas leituras do contador de energia de 32 bits (a volta é normal).
fn watts(prev: (Instant, u32), now: (Instant, u32), joules_per_count: f64) -> Option<f64> {
    let dt = now.0.checked_duration_since(prev.0)?.as_secs_f64();
    (dt > 0.0).then(|| f64::from(now.1.wrapping_sub(prev.1)) * joules_per_count / dt)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn tctl_sem_e_com_faixa_estendida() {
        assert!((tctl_from_raw(400 << 21) - 50.0).abs() < 1e-9);
        assert!((tctl_from_raw((400 << 21) | (1 << 19)) - 1.0).abs() < 1e-9);
        // Leitura real do 5700X3D (spike de 2026-11-20): 0x673b0000 -> 54,125 °C.
        assert!((tctl_from_raw(0x673b_0000) - 54.125).abs() < 1e-9);
    }

    #[test]
    fn ccd_invalido_e_valido() {
        assert_eq!(ccd_from_raw(0), None);
        assert!((ccd_from_raw((1 << 11) | 712).expect("válido") - 40.0).abs() < 1e-9);
    }

    #[test]
    fn intel_tjmax_e_leituras() {
        // TjMax 100 °C (bits 23:16 = 0x64); zero = padrão de 100.
        assert!((tjmax_from_raw(0x0064_0000) - 100.0).abs() < 1e-9);
        assert!((tjmax_from_raw(0x0069_0000) - 105.0).abs() < 1e-9);
        assert!((tjmax_from_raw(0) - TJMAX_DEFAULT).abs() < 1e-9);
        // Núcleo: 48 graus abaixo do TjMax com o bit 31 (válido).
        let core = (1u64 << 31) | (48 << 16);
        assert!((intel_temp(core, 100.0, true).expect("válido") - 52.0).abs() < 1e-9);
        assert_eq!(intel_temp(48 << 16, 100.0, true), None);
        // Pacote: sem o bit de validade.
        assert!((intel_temp(48 << 16, 100.0, false).expect("pacote") - 52.0).abs() < 1e-9);
        // RAPL: ESU = 14 (Haswell) -> 1/16384 J.
        assert!((joules_per_count(0x000A_0E03) - 1.0 / 16384.0).abs() < 1e-12);
    }

    /// Registro `SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX` de núcleo/pacote com uma máscara.
    /// O MSR por núcleo (Intel) é lido no processador onde a thread roda: com a afinidade
    /// trocada, a thread está mesmo no núcleo pedido, e a afinidade original volta no Drop.
    #[test]
    fn prende_a_thread_em_cada_nucleo() {
        use windows::Win32::System::Threading::{
            GetCurrentProcessorNumber, GetThreadGroupAffinity,
        };
        let info = read_topology_info().expect("topologia");
        assert!(!info.package_pins.is_empty());
        let affinity = || {
            let mut ga = GROUP_AFFINITY::default();
            // SAFETY: pseudo-handle da própria thread; estrutura local.
            unsafe { GetThreadGroupAffinity(GetCurrentThread(), &raw mut ga) }
                .ok()
                .expect("afinidade");
            (ga.Group, ga.Mask)
        };
        let before = affinity();
        for p in info.core_pins {
            let _pin = Pinned::to(p).expect("trocar afinidade");
            // Número do lógico dentro do grupo da thread (o grupo é o da afinidade).
            // SAFETY: sem pré-condições.
            let n = unsafe { GetCurrentProcessorNumber() };
            assert_eq!((affinity().0, 1u64 << n), (p.group, p.mask));
        }
        assert_eq!(affinity(), before);
    }

    #[test]
    fn agregacao_amd_e_intel() {
        use std::collections::HashMap;
        struct FakeAmd {
            smn: Result<HashMap<u32, u32>, String>,
            energy: Result<u64, String>,
        }
        impl AmdIo for FakeAmd {
            fn with_pci_lock<T>(
                &self,
                f: impl FnOnce(&dyn Fn(u32) -> Result<u32, String>) -> T,
            ) -> T {
                f(&|addr| match &self.smn {
                    Ok(m) => m
                        .get(&addr)
                        .copied()
                        .ok_or_else(|| format!("missing smn {addr:#x}")),
                    Err(e) => Err(e.clone()),
                })
            }
            fn msr(&self, _msr: u64) -> Result<u64, String> {
                self.energy.clone()
            }
        }

        let sup = cpu_support(0x19, 0x21).expect("Zen 3");
        let t0 = Instant::now();
        let mut last = vec![Some((t0 - Duration::from_secs(1), 100))];
        let amd_ok = FakeAmd {
            smn: Ok(HashMap::from([
                (SMN_THM_TCON_CUR_TMP, 500u32 << 21), // 62.5 C
                (0x0005_9954, (1 << 11) | 872),       // (872*0.125 - 49) = 60.0 C
                (0x0005_9958, (1 << 11) | 888),       // 62.0 C
            ])),
            energy: Ok(150),
        };
        let s = read_amd(&amd_ok, &sup, &Ok(0.5), &mut last);
        assert_eq!(s.tctl, Ok(62.5));
        assert_eq!(
            s.ccds,
            Ok(vec![("CCD1".into(), 60.0), ("CCD2".into(), 62.0)])
        );
        assert!(matches!(s.package_power, Ok(w) if (w - 25.0).abs() < 2.0));

        // Família sem CCD validado -> neutral; erro no lock Access_PCI propaga para Tctl e CCDs.
        let sup_rembrandt = cpu_support(0x19, 0x44).expect("Rembrandt");
        assert_eq!(sup_rembrandt, CcdSupport::MonolithicApu);
        let s_apu = read_amd(&amd_ok, &sup_rembrandt, &Ok(0.5), &mut last);
        assert_eq!(s_apu.ccds, neutral("monolithic APU (no CCD sensors)"));

        let sup_zen4 = cpu_support(0x19, 0x61).expect("Zen 4");
        let s_zen4 = read_amd(&amd_ok, &sup_zen4, &Ok(0.5), &mut last);
        assert_eq!(s_zen4.ccds, neutral("not validated on this CPU family"));

        let amd_lock_err = FakeAmd {
            smn: Err("Access_PCI denied".into()),
            energy: Ok(160),
        };
        let s_lock = read_amd(&amd_lock_err, &sup, &Ok(0.5), &mut last);
        assert_eq!(s_lock.tctl, fail("Access_PCI denied"));
        assert_eq!(s_lock.ccds, fail("CCD2: Access_PCI denied"));

        // CCD parcial falho não some calado: envenena `ccds`.
        let amd_ccd_err = FakeAmd {
            smn: Ok(HashMap::from([
                (SMN_THM_TCON_CUR_TMP, 500u32 << 21),
                (0x0005_9954, (1 << 11) | 872),
            ])),
            energy: Ok(170),
        };
        assert!(
            read_amd(&amd_ccd_err, &sup, &Ok(0.5), &mut last)
                .ccds
                .is_err()
        );

        // Intel: pacote único, fallback sem sensor de pacote, multi-soquete e erro parcial.
        struct FakeIntel {
            regs: HashMap<(u16, u64, u64), Result<u64, String>>,
        }
        impl IntelIo for FakeIntel {
            fn with_pin<T>(
                &self,
                pin: Pin,
                f: impl FnOnce(&dyn Fn(u64) -> Result<u64, String>) -> T,
            ) -> Result<T, String> {
                Ok(f(&|msr| {
                    self.regs
                        .get(&(pin.group, pin.mask, msr))
                        .cloned()
                        .unwrap_or_else(|| Err(format!("missing msr {msr:#x}")))
                }))
            }
        }
        let therm_valid = |tjmax: u64, below: u64| (1u64 << 31) | ((tjmax - below) << 16);
        let c0 = Pin { group: 0, mask: 1 };
        let c1 = Pin { group: 0, mask: 2 };
        let p0 = Pin { group: 0, mask: 1 };
        let p1 = Pin { group: 1, mask: 1 };
        // Multi-soquete com package_sensor = true: Package 0 e Package 1 nas zonas, tctl = mais
        // quente, potência somada entre soquetes e limit = maior TjMax.
        let intel = FakeIntel {
            regs: HashMap::from([
                ((0, 1, IA32_THERM_STATUS), Ok(therm_valid(100, 60))),
                ((0, 2, IA32_THERM_STATUS), Ok(therm_valid(105, 72))),
                ((0, 1, IA32_PACKAGE_THERM_STATUS), Ok((100 - 65) << 16)),
                ((1, 1, IA32_PACKAGE_THERM_STATUS), Ok((105 - 70) << 16)),
                ((0, 1, MSR_PKG_ENERGY_STATUS), Ok(200)),
                ((1, 1, MSR_PKG_ENERGY_STATUS), Ok(300)),
            ]),
        };
        let topo = IntelTopo {
            cores: vec![(c0, 100.0), (c1, 105.0)],
            packages: vec![(p0, 100.0), (p1, 105.0)],
            package_sensor: true,
        };
        let mut intel_last = vec![
            Some((t0 - Duration::from_secs(1), 150)),
            Some((t0 - Duration::from_secs(1), 250)),
        ];
        let si = read_intel(&intel, &topo, &Ok(0.5), &mut intel_last);
        assert_eq!(si.tctl, Ok(70.0));
        assert_eq!(si.limit, 105.0);
        assert_eq!(
            si.ccds,
            Ok(vec![
                ("Core 0".into(), 60.0),
                ("Core 1".into(), 72.0),
                ("Package 0".into(), 65.0),
                ("Package 1".into(), 70.0),
            ])
        );
        assert!(matches!(si.package_power, Ok(w) if (w - 50.0).abs() < 4.0));

        // Sem sensor de pacote: fallback para o núcleo mais quente.
        let topo_no_pkg = IntelTopo {
            cores: vec![(c0, 100.0), (c1, 105.0)],
            packages: vec![(p0, 100.0)],
            package_sensor: false,
        };
        let mut last1 = vec![Some((t0 - Duration::from_secs(1), 150))];
        let si_no_pkg = read_intel(&intel, &topo_no_pkg, &Ok(0.5), &mut last1);
        assert_eq!(si_no_pkg.tctl, Ok(72.0));

        // Falha parcial de núcleo envenena `zones`.
        let mut intel_err = FakeIntel { regs: intel.regs };
        intel_err
            .regs
            .insert((0, 2, IA32_THERM_STATUS), Err("msr fault".into()));
        let si_err = read_intel(&intel_err, &topo_no_pkg, &Ok(0.5), &mut last1);
        assert_eq!(si_err.ccds, fail("Core 1: msr fault"));
    }

    #[test]
    fn tabela_de_familias() {
        assert!(matches!(
            cpu_support(0x19, 0x21),
            Some(CcdSupport::Validated { .. })
        ));
        assert_eq!(cpu_support(0x19, 0x44), Some(CcdSupport::MonolithicApu));
        assert_eq!(cpu_support(0x19, 0x61), Some(CcdSupport::Unvalidated));
        assert_eq!(cpu_support(0x17, 0x71), Some(CcdSupport::Unvalidated));
        assert_eq!(cpu_support(0x16, 0x00), None);
    }

    #[test]
    fn potencia_com_volta_do_contador() {
        let t0 = Instant::now();
        let t1 = t0 + Duration::from_secs(2);
        // 100 contagens atravessando a volta de 32 bits, 0,5 J cada, em 2 s = 25 W.
        let w = watts((t0, u32::MAX - 49), (t1, 50), 0.5).expect("watts");
        assert!((w - 25.0).abs() < 1e-9, "{w}");
        assert_eq!(watts((t1, 0), (t0, 0), 0.5), None);
    }

    /// Rodar elevado, com o PawnIO instalado: `cargo test pawnio_real -- --ignored`.
    #[test]
    #[ignore = "hardware: PawnIO instalado e terminal elevado"]
    fn pawnio_real() {
        let mut c = PawnIoCollector::new();
        let _ = c.read();
        std::thread::sleep(Duration::from_millis(500));
        let s = c.read().expect("sensores");
        let t = s.tctl.expect("Tctl");
        assert!((10.0..110.0).contains(&t), "{t}");
        let w = s.package_power.expect("potência");
        assert!((1.0..400.0).contains(&w), "{w}");
        println!("Tctl {t:.1} °C, CCD {:?}, {w:.1} W", s.ccds);
    }
}
