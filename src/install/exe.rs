//! Cópia e troca do executável e dos módulos do PawnIO na pasta instalada (instalação e
//! atualização), com o exe em uso posto de lado como `.old`.

use super::acl::{check_tree, create_protected, is_link, secure_owner_tree};
use super::*;

/// Versão da cópia instalada (`wintop.exe --version`), se houver uma.
pub(super) fn installed_version(exe: &Path) -> Option<String> {
    if !exe.is_file() {
        return None;
    }
    let out = std::process::Command::new(exe)
        .arg("--version")
        .output()
        .ok()?;
    let s = String::from_utf8_lossy(&out.stdout);
    s.trim().strip_prefix("wintop ").map(str::to_string)
}

/// Teto para leitura do próprio executável (o binário distribuído tem ~2 MB).
pub(super) const MAX_OWN_EXE_BYTES: u64 = 64 << 20;

/// Caminho real da imagem em execução pelo kernel (`QueryFullProcessImageNameW`), que acompanha
/// renomeações (diferente de `current_exe()`, que lê o cache estático do PEB).
pub(super) fn process_image_path() -> Result<PathBuf, String> {
    // SAFETY: pseudo-handle do processo atual.
    image_path(unsafe { windows::Win32::System::Threading::GetCurrentProcess() })
}

/// Caminho Win32 da imagem do processo `process` (handle com consulta limitada basta).
pub(super) fn image_path(process: HANDLE) -> Result<PathBuf, String> {
    use windows::Win32::System::Threading::{PROCESS_NAME_WIN32, QueryFullProcessImageNameW};
    let mut buf = vec![0u16; 1024];
    loop {
        let mut len = buf.len() as u32;
        // SAFETY: handle de processo válido e buffer local com capacidade em caracteres.
        match unsafe {
            QueryFullProcessImageNameW(
                process,
                PROCESS_NAME_WIN32,
                windows::core::PWSTR(buf.as_mut_ptr()),
                &raw mut len,
            )
        } {
            Ok(()) => {
                let s = String::from_utf16_lossy(&buf[..len as usize]);
                return Ok(PathBuf::from(s));
            }
            Err(e) if buf.len() < 32_768 => {
                let _ = e;
                buf.resize(buf.len() * 2, 0);
            }
            Err(e) => return Err(format!("QueryFullProcessImageNameW: {e}")),
        }
    }
}

/// Lê os bytes do próprio executável em execução sem TOCTOU de renomeação: abre o caminho real
/// informado pelo kernel sem `FILE_SHARE_DELETE`/`FILE_SHARE_WRITE`, confere que não é link nem
/// hardlink e revalida o caminho final contra a imagem atual com o handle travado.
pub(super) fn read_own_exe() -> Result<(PathBuf, Vec<u8>), String> {
    let image = process_image_path()?;
    let file = crate::userfile::CheckedFile::open_read(&image)?;
    // Com o handle segurando sem FILE_SHARE_DELETE, o caminho final não pode mudar: confere
    // contra a imagem real do processo novamente para provar que lemos o próprio binário.
    let image_now = process_image_path()?;
    if !file.matches(&image_now) {
        return Err("running executable was moved during install (refused)".into());
    }
    let bytes = file.read_all(MAX_OWN_EXE_BYTES)?;
    Ok((image_now, bytes))
}

/// Prepara `new` removendo sobras/links e criando o arquivo protegido.
fn stage_protected_new(new: &Path, data: &[u8]) -> Result<(), String> {
    if new.exists() || is_link(new) {
        std::fs::remove_file(new).map_err(|e| format!("{}: {e}", new.display()))?;
    }
    create_protected(new, data, true)
}

/// Troca o exe instalado mesmo com o wintop aberto: o Windows deixa renomear um exe em
/// execução (não sobrescrever). O novo entra como `.new` já protegido (dono Administradores), o
/// atual vira `.old` e o novo assume o nome; a instância aberta segue na versão antiga até fechar.
pub(super) fn replace_exe(exe_bytes: &[u8], exe: &Path) -> Result<(), String> {
    let new = exe.with_extension("exe.new");
    stage_protected_new(&new, exe_bytes)?;
    if swap_in(&new, exe)? {
        println!("wintop is open: the new version starts the next time it opens");
    }
    Ok(())
}

/// Nome único de sobra `.old` quando `wintop.exe.old` ainda está em execução.
fn unique_old_name() -> String {
    format!("wintop.exe.{}.{}.old", std::process::id(), stamp())
}

/// Protocolo de troca atômica do exe (`exe.new` -> `exe`, atual -> `exe.old` com rollback em
/// erro). Compartilhado entre a instalação (`Program Files`) e a atualização portátil (`userfile`).
pub(super) fn swap_exe(
    free_old: impl FnOnce() -> Result<(), String>,
    move_current_to_old: impl FnOnce() -> Result<(), String>,
    move_new_to_current: impl FnOnce() -> Result<(), String>,
    restore_old_to_current: impl FnOnce(),
    remove_new: impl FnOnce(),
    cleanup_old: impl FnOnce(),
) -> Result<(), String> {
    if let Err(e) = free_old() {
        remove_new();
        return Err(e);
    }
    if let Err(e) = move_current_to_old() {
        remove_new();
        return Err(e);
    }
    if let Err(e) = move_new_to_current() {
        restore_old_to_current();
        remove_new();
        return Err(e);
    }
    cleanup_old();
    Ok(())
}

/// Tira o `exe.old` do caminho: apagado se ninguém o usa; em uso (o processo que reabriu a
/// versão nova espera por ela rodando do `.old`), renomeado para um nome único (o Windows deixa
/// renomear um exe em execução), limpo depois por `remove_stale_old`.
pub(super) fn free_old(old: &Path) -> Result<(), String> {
    if is_link(old) {
        return Err(format!("{} is a link (refused)", old.display()));
    }
    if !old.exists() || std::fs::remove_file(old).is_ok() {
        return Ok(());
    }
    let unique = old.parent().map_or_else(
        || PathBuf::from(unique_old_name()),
        |d| d.join(unique_old_name()),
    );
    std::fs::rename(old, &unique).map_err(|e| format!("{}: {e}", old.display()))
}

/// Marca de tempo para nomes únicos.
pub(super) fn stamp() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos())
}

/// `wintop.exe.old` e `wintop.exe.<pid>.<marca>.old` (sobras de trocas com o exe em uso).
pub(super) fn is_old_exe(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    n == "wintop.exe.old"
        || n.strip_prefix("wintop.exe.")
            .and_then(|r| r.strip_suffix(".old"))
            .is_some_and(|mid| {
                mid.split('.').count() == 2
                    && mid
                        .split('.')
                        .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
            })
}

/// Apaga (melhor esforço) as sobras `.old` da pasta instalada que ninguém usa mais.
fn remove_stale_old_installed() {
    let Ok(dir) = install_dir() else {
        return;
    };
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return;
    };
    for e in entries.flatten() {
        let p = e.path();
        if is_old_exe(&e.file_name().to_string_lossy()) && !is_link(&p) {
            let _ = std::fs::remove_file(&p);
        }
    }
}

/// De onde esta cópia roda.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Mode {
    /// `<Program Files>\wintop\wintop.exe`.
    Installed,
    /// Pasta do exe, com o `config.toml` dela.
    Portable(PathBuf),
    /// Pasta do exe, sem escolha feita ainda.
    Undecided(PathBuf),
}

/// Modo desta cópia (pelo caminho do exe e pelo `config.toml` ao lado).
pub fn mode() -> Mode {
    let Ok(me) = std::env::current_exe() else {
        return Mode::Undecided(PathBuf::new());
    };
    let dir = me.parent().map_or_else(PathBuf::new, crate::win::long_path);
    if let Ok(inst) = install_dir()
        && canon(&dir) == canon(&inst)
    {
        return Mode::Installed;
    }
    if dir.join("config.toml").is_file() {
        Mode::Portable(dir)
    } else {
        Mode::Undecided(dir)
    }
}

/// Atualização aplicada no disco, pronta para reabrir a versão nova.
///
/// Na cópia portátil, mantém a pasta e o exe travados (sem escrita nem rename por processos sem
/// elevação) até `relaunch` abrir o processo filho.
pub struct PendingRestart {
    exe: PathBuf,
    _held: Option<(crate::userfile::UserDir, crate::userfile::Held)>,
}

impl std::fmt::Debug for PendingRestart {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PendingRestart")
            .field("exe", &self.exe)
            .field("held", &self._held.is_some())
            .finish()
    }
}

impl PendingRestart {
    pub fn exe(&self) -> &Path {
        &self.exe
    }

    /// Reabre a versão nova no mesmo console e espera por ela. Na cópia portátil o exe segue
    /// travado (e conferido) até o processo filho existir.
    pub fn relaunch(self) -> std::io::Result<std::process::ExitStatus> {
        let child = std::process::Command::new(&self.exe).spawn();
        drop(self._held);
        child?.wait()
    }
}

/// Tira o `wintop.exe.old` do caminho (ver `free_old`): apagado, ou renomeado para um nome
/// único se ainda estiver em uso.
fn free_old_user(d: &crate::userfile::UserDir) -> Result<(), String> {
    if d.remove("wintop.exe.old").is_ok() {
        return Ok(());
    }
    d.rename("wintop.exe.old", &unique_old_name()).map(|_| ())
}

/// Troca a cópia portátil em `dir` (pasta do usuário: tudo pelo `userfile`, sem seguir links).
/// O exe novo é gravado inteiro como `.new` antes de mexer no atual: a pasta nunca fica sem
/// `wintop.exe` além do instante entre os dois renames.
pub(super) fn apply_portable(
    dir: &Path,
    exe_bytes: &[u8],
    modules: &[(String, Vec<u8>)],
) -> Result<PendingRestart, String> {
    let d = crate::userfile::UserDir::open_exe_dir(dir)?;
    if !modules.is_empty() {
        let m = d
            .sub("modules", true)?
            .ok_or("modules folder not created")?;
        for (f, data) in modules {
            m.write_bytes(f, data)?;
        }
    }
    d.write_bytes("wintop.exe.new", exe_bytes)?;
    swap_exe(
        || free_old_user(&d),
        || d.rename("wintop.exe", "wintop.exe.old").map(|_| ()),
        || d.rename("wintop.exe.new", "wintop.exe").map(|_| ()),
        || {
            let _ = d.rename("wintop.exe.old", "wintop.exe");
        },
        || {
            let _ = d.remove("wintop.exe.new");
        },
        || {
            // Apagado se ninguém o usa (o exe em execução fica até a próxima abertura).
            let _ = d.remove("wintop.exe.old");
        },
    )?;
    let held = d.hold("wintop.exe", exe_bytes)?;
    Ok(PendingRestart {
        exe: dir.join("wintop.exe"),
        _held: Some((d, held)),
    })
}

/// Aplica `exe_bytes` e `modules` na cópia em uso (instalada ou portátil).
pub fn apply_update(
    mode: &Mode,
    exe_bytes: &[u8],
    modules: &[(String, Vec<u8>)],
) -> Result<PendingRestart, String> {
    match mode {
        Mode::Installed => {
            update_installed(exe_bytes, modules)?;
            let exe = install_dir()?.join("wintop.exe");
            Ok(PendingRestart { exe, _held: None })
        }
        Mode::Portable(d) | Mode::Undecided(d) => apply_portable(d, exe_bytes, modules),
    }
}

/// Na partida: apaga (melhor esforço) as sobras `.old` de trocas anteriores que ninguém usa.
pub fn remove_stale_old(mode: &Mode) {
    match mode {
        Mode::Installed => remove_stale_old_installed(),
        Mode::Portable(d) | Mode::Undecided(d) => {
            let Ok(entries) = std::fs::read_dir(d) else {
                return;
            };
            let old: Vec<String> = entries
                .flatten()
                .map(|e| e.file_name().to_string_lossy().to_string())
                .filter(|n| is_old_exe(n))
                .collect();
            if old.is_empty() {
                return;
            }
            if let Ok(dir) = crate::userfile::UserDir::open_exe_dir(d) {
                for n in old {
                    let _ = dir.remove(&n);
                }
            }
        }
    }
}

/// `exe.new` (já gravado) assume o lugar de `exe`; o atual vira `exe.old` (apagado se não estiver
/// em uso). Devolve `true` se havia uma instância rodando a partir de `exe`.
pub(super) fn swap_in(new: &Path, exe: &Path) -> Result<bool, String> {
    let old = exe.with_extension("exe.old");
    let mut was_running = false;
    swap_exe(
        || free_old(&old),
        || {
            if exe.exists() {
                std::fs::rename(exe, &old).map_err(|e| format!("{}: {e}", exe.display()))?;
                was_running = running_from(exe);
            }
            Ok(())
        },
        || std::fs::rename(new, exe).map_err(|e| format!("{}: {e}", exe.display())),
        || {
            let _ = std::fs::rename(&old, exe);
        },
        || {
            let _ = std::fs::remove_file(new);
        },
        || {
            let _ = std::fs::remove_file(&old);
        },
    )?;
    Ok(was_running)
}

/// Grava a lista de módulos na pasta `mdir` protegida, cada um via arquivo exclusivo + rename.
pub(super) fn write_protected_modules(
    mdir: &Path,
    modules: &[(String, Vec<u8>)],
) -> Result<(), String> {
    if is_link(mdir) {
        return Err(format!("{} is a link (refused)", mdir.display()));
    }
    std::fs::create_dir_all(mdir).map_err(|e| format!("{}: {e}", mdir.display()))?;
    for (name, data) in modules {
        if !MODULE_FILES.contains(&name.as_str()) {
            continue;
        }
        let dst = mdir.join(name);
        let tmp = mdir.join(format!("{name}.new"));
        if tmp.exists() || is_link(&tmp) {
            std::fs::remove_file(&tmp).map_err(|e| format!("{}: {e}", tmp.display()))?;
        }
        create_protected(&tmp, data, true)?;
        let r = if is_link(&dst) {
            Err(format!("{} is a link (refused)", dst.display()))
        } else {
            std::fs::rename(&tmp, &dst).map_err(|e| format!("{}: {e}", dst.display()))
        };
        if r.is_err() {
            let _ = std::fs::remove_file(&tmp);
        }
        r?;
    }
    Ok(())
}

/// Atualização automática da cópia instalada (o processo elevado roda dela): o exe e os módulos
/// novos (já conferidos pela assinatura) são gravados protegidos na própria pasta e trocados no
/// lugar; a tarefa e o atalho não mudam. A ACL da pasta é conferida antes e depois.
fn update_installed(exe_bytes: &[u8], modules: &[(String, Vec<u8>)]) -> Result<(), String> {
    let dir = install_dir()?;
    check_tree(&dir)?;
    let exe = dir.join("wintop.exe");
    let new = exe.with_extension("exe.new");
    // Módulos antes do exe: um módulo novo com o exe antigo é inofensivo (mesmo formato), o
    // contrário pode não ser.
    write_protected_modules(&dir.join("modules"), modules)?;
    stage_protected_new(&new, exe_bytes)?;
    let _ = swap_in(&new, &exe)?;
    secure_owner_tree(&dir)?;
    check_tree(&dir)
}

/// Há um wintop aberto a partir de `exe` (pelo `.old` ainda travado depois da troca).
pub(super) fn running_from(exe: &Path) -> bool {
    let old = exe.with_extension("exe.old");
    // Exe em execução não pode ser apagado: se o .old some, ninguém o usava.
    old.exists() && std::fs::OpenOptions::new().write(true).open(&old).is_err()
}

/// Arquivos de `modules\` que a instalação leva (o que o wintop usa e a licença dele).
/// Os `.bin` são obrigatórios (os módulos do PawnIO: AMD e Intel).
pub const MODULE_FILES: [&str; 4] = [
    "AMDFamily17.bin",
    "IntelMSR.bin",
    "COPYING-LGPL-2.1",
    "README.md",
];

/// Teto de tamanho de cada arquivo de `modules\` lido da pasta de origem.
pub(super) const MAX_MODULE_BYTES: u64 = 16 << 20;

/// Confere que todos os módulos `.bin` obrigatórios do PawnIO estão presentes.
pub fn validate_required_modules(
    modules: &[(String, Vec<u8>)],
    missing_msg: impl Fn(&str) -> String,
) -> Result<(), String> {
    for f in MODULE_FILES.iter().filter(|f| f.ends_with(".bin")) {
        if !modules.iter().any(|(n, _)| n == f) {
            return Err(missing_msg(f));
        }
    }
    Ok(())
}

/// Lê a lista fechada de `modules\` na memória pelo `userfile` (sem seguir links nem hardlinks,
/// ancorando a pasta contra troca entre a validação e a leitura). O módulo é obrigatório.
pub(super) fn read_modules(from: &Path) -> Result<Vec<(String, Vec<u8>)>, String> {
    let src = crate::userfile::UserDir::open_exe_dir(from).map_err(|e| {
        if from.exists() {
            e
        } else {
            format!(
                "{} not found: extract the whole zip next to wintop.exe",
                from.join(MODULE_FILES[0]).display()
            )
        }
    })?;
    let mut out = Vec::new();
    for f in MODULE_FILES {
        if let Some(data) = src.read_bytes(f, MAX_MODULE_BYTES)? {
            out.push((f.to_string(), data));
        }
    }
    validate_required_modules(&out, |f| {
        format!(
            "{} not found: extract the whole zip next to wintop.exe",
            from.join(f).display()
        )
    })?;
    Ok(out)
}
