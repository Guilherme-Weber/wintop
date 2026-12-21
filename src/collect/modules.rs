//! Runtimes de GPU de um processo, **sob demanda** (tecla na aba GPU): os módulos carregados
//! pelo snapshot do Toolhelp (`TH32CS_SNAPMODULE`), que abre o processo com leitura de memória.
//!
//! Por isso nunca roda num processo com o hook do RTSS (apps 3D, possivelmente o jogo com
//! anticheat): quem chama passa a lista e o pedido é recusado antes de abrir qualquer coisa.
//! Acesso negado (processo protegido) vira o estado neutro "protected".

use windows::Win32::Foundation::{ERROR_ACCESS_DENIED, ERROR_PARTIAL_COPY};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, MODULEENTRY32W, Module32FirstW, Module32NextW, TH32CS_SNAPMODULE,
    TH32CS_SNAPMODULE32,
};

use crate::model::{Metric, fail, neutral};
use crate::win::{from_wide, own};

/// Módulo (minúsculo) → runtime exibido.
const RUNTIMES: &[(&str, &str)] = &[
    ("nvcuda.dll", "CUDA"),
    ("cudart64_", "CUDA"),
    ("vulkan-1.dll", "Vulkan"),
    ("d3d12.dll", "D3D12"),
    ("d3d12core.dll", "D3D12"),
    ("d3d11.dll", "D3D11"),
    ("d3d10.dll", "D3D10"),
    ("d3d9.dll", "D3D9"),
    ("opengl32.dll", "OpenGL"),
    ("onnxruntime.dll", "ONNX"),
    ("directml.dll", "DirectML"),
    ("nvencodeapi64.dll", "NVENC"),
    ("nvcuvid.dll", "NVDEC"),
    ("opencl.dll", "OpenCL"),
];

/// Runtimes reconhecidos numa lista de módulos, sem repetição, na ordem de `RUNTIMES`.
/// Case-insensitive, without lowercased copies of the module names.
pub fn classify(modules: &[impl AsRef<str>]) -> Vec<&'static str> {
    let mut out: Vec<&'static str> = Vec::new();
    for (prefix, name) in RUNTIMES {
        let hit = modules.iter().map(AsRef::as_ref).any(|m: &str| {
            if prefix.ends_with('_') {
                crate::win::starts_with_ignore_ascii_case(m, prefix)
            } else {
                m.eq_ignore_ascii_case(prefix)
            }
        });
        if hit && !out.contains(name) {
            out.push(name);
        }
    }
    out
}

/// Runtimes do processo `pid`, que a interface mostrava com o nome `name`. `hooked`: PIDs com
/// o hook do RTSS na última amostra da thread do RTSS.
///
/// Antes de abrir: (1) `hooked`; (2) a Shared Memory do RTSS relida agora (um jogo que abriu
/// depois da última amostra); (3) o PID ainda é o mesmo processo (PID reaproveitado por um
/// jogo novo). Qualquer dúvida = não abre. Fica o caso de um jogo que o RTSS não engancha
/// (perfil excluído): por isso a leitura é só sob demanda, nunca automática.
/// Processo mais novo que isto não é aberto: o hook do RTSS entra alguns instantes depois do
/// início (um jogo recém-aberto ainda não aparece como 3D).
const MIN_AGE: u64 = 5 * 10_000_000; // 5 s em 100 ns

/// Instante atual em FILETIME (100 ns desde 1601), a mesma base do instante de criação.
fn now_filetime() -> u64 {
    // SAFETY: sem pré-condições; devolve a estrutura por valor.
    crate::win::filetime(unsafe {
        windows::Win32::System::SystemInformation::GetSystemTimeAsFileTime()
    })
}

/// `create`: instante de criação do processo que a interface mostrava (quando conhecido).
#[expect(
    clippy::disallowed_methods,
    reason = "snapshot de módulos só sob demanda, depois das recusas de hook, jogo e PID novo"
)]
pub fn runtimes(
    pid: u32,
    name: &str,
    create: Option<u64>,
    hooked: &[u32],
) -> Metric<Vec<&'static str>> {
    const SKIP: &str = "skipped: 3D app hooked by RTSS (anticheat safety)";
    if hooked.contains(&pid) {
        return neutral(SKIP);
    }
    if pid <= 4 {
        return neutral("protected");
    }
    match super::rtss::hooked_now() {
        Ok(now) if now.contains(&pid) => return neutral(SKIP),
        Ok(_) => {}
        Err(e) => return neutral(format!("skipped: {e} (anticheat safety)")),
    }
    match super::procs::identity_of(pid) {
        Ok(Some((n, c))) if n == name && create.is_none_or(|x| x == c) => {
            if now_filetime().saturating_sub(c) < MIN_AGE {
                return neutral("skipped: started less than 5 s ago (anticheat safety)");
            }
        }
        Ok(_) => return neutral("process changed: select it again"),
        Err(e) => return fail(e),
    }
    // ERROR_PARTIAL_COPY: o processo ainda está carregando módulos; uma nova tentativa basta.
    let mut last = String::new();
    for _ in 0..2 {
        // SAFETY: sem pré-condições; o handle devolvido passa a ter dono logo abaixo.
        match unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPMODULE | TH32CS_SNAPMODULE32, pid) } {
            Ok(h) => {
                // SAFETY: snapshot válido e sem outro dono.
                let snap = unsafe { own(h) };
                let h = windows::Win32::Foundation::HANDLE(
                    std::os::windows::io::AsRawHandle::as_raw_handle(&snap),
                );
                let mut e = MODULEENTRY32W {
                    dwSize: size_of::<MODULEENTRY32W>() as u32,
                    ..Default::default()
                };
                let mut names = Vec::new();
                // SAFETY: estrutura local com dwSize preenchido.
                let mut ok = unsafe { Module32FirstW(h, &raw mut e) }.is_ok();
                while ok {
                    names.push(from_wide(&e.szModule));
                    // SAFETY: idem.
                    ok = unsafe { Module32NextW(h, &raw mut e) }.is_ok();
                }
                return Ok(classify(&names));
            }
            Err(e) if e.code() == ERROR_ACCESS_DENIED.to_hresult() => {
                return neutral("protected");
            }
            Err(e) if e.code() == ERROR_PARTIAL_COPY.to_hresult() => last = e.to_string(),
            Err(e) => return fail(format!("module list: {e}")),
        }
    }
    fail(format!("module list: {last}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reconhece_runtimes() {
        let m = [
            "game.exe",
            "D3D11.dll",
            "nvcuda.dll",
            "cudart64_12.dll",
            "vulkan-1.dll",
        ];
        assert_eq!(classify(&m), vec!["CUDA", "Vulkan", "D3D11"]);
        assert!(classify(&["kernel32.dll"]).is_empty());
    }

    #[test]
    fn processo_com_hook_nem_e_aberto() {
        assert_eq!(
            runtimes(1234, "game.exe", None, &[1234]),
            neutral("skipped: 3D app hooked by RTSS (anticheat safety)")
        );
        assert_eq!(runtimes(4, "System", None, &[]), neutral("protected"));
    }

    fn my_name() -> String {
        super::super::procs::name_of(std::process::id())
            .expect("lista")
            .expect("o próprio processo")
    }

    /// Com o RTSS aberto: o próprio processo (sem hook) é lido; com outro nome, recusado.
    #[test]
    #[ignore = "hardware: precisa do RTSS aberto"]
    fn o_proprio_processo() {
        let me = std::process::id();
        // Outro teste já carregou DXGI neste processo: o RTSS o enganchou e tudo é recusado
        // antes de abrir (a trava funcionando).
        if super::super::rtss::hooked_now().is_ok_and(|l| l.contains(&me)) {
            let r = runtimes(me, &my_name(), None, &[]);
            assert!(
                r.as_ref()
                    .is_err_and(|e| e.to_string().contains("hooked by RTSS")),
                "{r:?}"
            );
            return;
        }
        // O processo de teste tem menos de 5 s de vida: recusado; esperando, é lido.
        let (_, create) = super::super::procs::identity_of(me)
            .expect("lista")
            .expect("o próprio processo");
        let age_s = now_filetime().saturating_sub(create) / 10_000_000;
        if age_s < 5 {
            assert!(runtimes(me, &my_name(), Some(create), &[]).is_err());
            std::thread::sleep(std::time::Duration::from_secs(5 - age_s + 1));
        }
        let r = runtimes(me, &my_name(), Some(create), &[]).expect("módulos do próprio processo");
        // O executável de teste não carrega runtime de GPU.
        assert!(!r.contains(&"CUDA"), "{r:?}");
        assert_eq!(
            runtimes(me, "outro.exe", None, &[]),
            neutral("process changed: select it again")
        );
        assert_eq!(
            runtimes(me, &my_name(), Some(create + 1), &[]),
            neutral("process changed: select it again"),
            "mesmo nome, outro instante de criação = outro processo"
        );
    }
}
