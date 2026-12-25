//! Atalho sem UAC (Etapa 7): `wintop --install` e `wintop --uninstall`.
//!
//! Como funciona: uma tarefa agendada ("wintop") com privilégio máximo, só com o login do
//! usuário e sem gatilhos, roda `C:\Program Files\wintop\wintop.exe`; o atalho do Menu Iniciar
//! chama `schtasks /run`. Assim o wintop abre elevado sem a janela do UAC.
//!
//! Isso é uma porta de elevação se alguém sem elevação puder trocar o executável. Por isso:
//! - só vale para o executável em `<Program Files>\wintop` (o instalador copia para lá);
//! - antes de criar a tarefa, a ACL da pasta e do executável é conferida: nenhuma entrada dá
//!   escrita a Todos, Usuários, Usuários autenticados, Interativo ou ao próprio usuário, e o
//!   dono é Administradores, SYSTEM ou TrustedInstaller;
//! - o registro, a remoção e o disparo da tarefa usam a API COM nativa `ITaskService` diretamente
//!   em memória (sem gravar XML temporário em disco nem abrir subprocesso `schtasks.exe`).

use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};

use windows::Win32::Foundation::HANDLE;
use windows::Win32::Security::Authorization::{GetNamedSecurityInfoW, SE_FILE_OBJECT};
use windows::Win32::Security::{
    ACCESS_ALLOWED_ACE, ACE_HEADER, ACL, DACL_SECURITY_INFORMATION, GetAce,
    OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID,
};
use windows::core::PCWSTR;

use crate::win::{SecurityDescriptor, known_folder, own, sid_string, wide};

#[expect(
    unsafe_code,
    reason = "security descriptors and ACL checks (SDDL, GetNamedSecurityInfoW)"
)]
mod acl;
#[expect(
    unsafe_code,
    reason = "image path of a running process (QueryFullProcessImageNameW)"
)]
mod exe;
#[expect(
    unsafe_code,
    reason = "Task Scheduler COM interfaces for the no-UAC shortcut"
)]
mod task;
#[expect(
    unsafe_code,
    reason = "Installed Apps registry entry and removal through Win32"
)]
mod uninstall;

use acl::{check_tree, is_link, secure, secure_owner_tree, unsafe_acl};
use exe::{
    installed_version, read_modules, read_own_exe, read_terminal, replace_exe,
    write_protected_modules, write_protected_terminal,
};
use task::{TASK, create_shortcut, register_task};
use uninstall::register_uninstall;

pub use acl::trusted_file;
pub use exe::{
    MODULE_FILES, Mode, PendingRestart, apply_update, mode, remove_stale_old,
    validate_required_modules, validate_required_terminal,
};
pub use task::run_task;
pub use uninstall::uninstall;

/// `<Program Files>\wintop`.
pub fn install_dir() -> Result<PathBuf, String> {
    Ok(known_folder(&windows::Win32::UI::Shell::FOLDERID_ProgramFiles)?.join("wintop"))
}

/// Pasta do Menu Iniciar do usuário: (pasta pai, nome) para o `userfile` (é do usuário e
/// redirecionável sem elevação: nada de caminho direto como administrador).
fn programs() -> Result<(PathBuf, String), String> {
    let p = known_folder(&windows::Win32::UI::Shell::FOLDERID_Programs)?;
    let name = p
        .file_name()
        .ok_or("no Start menu folder name")?
        .to_string_lossy()
        .to_string();
    let parent = p.parent().ok_or("no Start menu parent")?.to_path_buf();
    Ok((parent, name))
}

const LNK: &str = "wintop.lnk";

/// Caminho para comparar: sem diferenciar maiúsculas e com links resolvidos (como o Windows).
fn canon(p: &Path) -> String {
    std::fs::canonicalize(p).map_or_else(
        |_| p.to_string_lossy().to_lowercase(),
        |c| c.to_string_lossy().to_lowercase(),
    )
}

/// `wintop --install`: copia para `<Program Files>\wintop`, confere a ACL, cria a tarefa e o
/// atalho. Mensagens para o console (em inglês, como a interface).
pub fn install() -> Result<(), String> {
    if !crate::win::is_elevated() {
        return Err("run --install elevated (the executable asks for it)".into());
    }
    let dir = install_dir()?;
    let exe = dir.join("wintop.exe");
    let (me, exe_bytes) = read_own_exe()?;
    let here = me.parent().ok_or("no executable folder")?;
    // Antes de gravar qualquer coisa: a pasta pai (Program Files) e a de destino, se já existe,
    // sem links e sem escrita para quem não é administrador (senão a cópia em si já seria
    // gravar como administrador num lugar que outro controla).
    let parent = dir.parent().ok_or("no Program Files folder")?;
    if is_link(parent) {
        return Err(format!(
            "{} is a link: refusing to install",
            parent.display()
        ));
    }
    let p = unsafe_acl(parent)?;
    if !p.is_empty() {
        return Err(format!(
            "{} is writable without elevation: {}",
            parent.display(),
            p.join("; ")
        ));
    }
    if dir.exists() {
        check_tree(&dir).map_err(|e| format!("{e} (remove {} and try again)", dir.display()))?;
    } else {
        std::fs::create_dir(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    // Sempre, mesmo com a pasta já existente: uma pasta criada à mão herda o CREATOR OWNER de
    // Program Files (o que o wintop criar nela seria do usuário, com controle total).
    secure(&dir, true)?;
    check_tree(&dir)?;
    let tdir = dir.join(crate::terminal::TERMINAL_DIR);
    let term_exe = tdir.join(crate::terminal::TERMINAL_EXE);
    if !same_file(&me, &exe) {
        // Os módulos e o terminal portátil são lidos na memória pelo `userfile` antes de tocar o
        // destino: sem TOCTOU entre a validação e a cópia, e sem deixar a instalação pela metade
        // em caso de erro.
        let modules = read_modules(&here.join("modules"))?;
        let terminal = read_terminal(&here.join(crate::terminal::TERMINAL_DIR))?;
        let before = installed_version(&exe);
        write_protected_modules(&dir.join("modules"), &modules)?;
        write_protected_terminal(&tdir, &exe, &terminal)?;
        replace_exe(&exe_bytes, &exe)?;
        match before {
            Some(v) => println!(
                "updated {} ({v} -> {})",
                dir.display(),
                env!("CARGO_PKG_VERSION")
            ),
            None => println!("copied to {}", dir.display()),
        }
    } else if term_exe.is_file() {
        // Re-running `--install` from Program Files refreshes the hardened settings.json and task.
        write_protected_terminal(&tdir, &exe, &[])?;
    }
    if !term_exe.is_file() {
        return Err(format!(
            "{} not found: reinstall from the full zip or setup.exe",
            term_exe.display()
        ));
    }
    // Depois da cópia: tudo o que o wintop elevado executa ou carrega (exe, módulos do PawnIO e
    // terminal portátil com settings.json) com dono Administradores e protegido.
    secure_owner_tree(&dir)?;
    check_tree(&dir)?;
    let user = crate::win::user_sid().ok_or("could not read the user SID")?;
    let task_args = crate::terminal::task_arguments(&exe);
    register_task(&term_exe, Some(&task_args), &user)?;
    println!(
        "scheduled task \"{TASK}\" created (runs {} elevated via portable Windows Terminal)",
        exe.display()
    );
    let lnk = write_start_shortcut(&dir, &exe)?;
    println!("Start menu shortcut: {}", lnk.display());
    register_uninstall(&dir, &exe)?;
    println!("listed in Installed apps (uninstall from there or with --uninstall)");
    Ok(())
}

/// Writes the Start menu shortcut (the no-UAC `wintop` task, with wintop's taskbar identity). It
/// is built in the protected install folder and copied into the Start menu by `userfile`, without
/// following links or redirections of the user's folder. Also called by an in-app update, so an
/// existing shortcut picks up changes such as the taskbar identity without the setup.
pub(crate) fn write_start_shortcut(dir: &Path, exe: &Path) -> Result<PathBuf, String> {
    let bytes = shortcut_bytes(dir, exe)?;
    let (base, name) = programs()?;
    let menu = crate::userfile::UserDir::open(&base, &name, false)?
        .ok_or("Start menu folder not found")?;
    menu.write_bytes(LNK, &bytes)?;
    // Best effort: the Start menu shortcut is what matters for the install itself.
    let _ = repair_pins_with(dir, || Ok(bytes));
    Ok(menu.file(LNK))
}

/// The Start menu shortcut's bytes, built in the protected install folder.
fn shortcut_bytes(dir: &Path, exe: &Path) -> Result<Vec<u8>, String> {
    let tmp = dir.join("wintop.lnk.tmp");
    if tmp.exists() || is_link(&tmp) {
        std::fs::remove_file(&tmp).map_err(|e| format!("{}: {e}", tmp.display()))?;
    }
    if let Err(e) = create_shortcut(&tmp, exe) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    let bytes = std::fs::read(&tmp).map_err(|e| format!("{}: {e}", tmp.display()));
    let _ = std::fs::remove_file(&tmp);
    bytes
}

/// Rewrites taskbar pins that start wintop's own files directly as the Start menu shortcut (the
/// no-UAC task, wintop's taskbar identity). A pin of the bare portable `WindowsTerminal.exe`
/// starts an unelevated terminal, which cannot launch wintop (0x800702E4), and shows as a second
/// button next to the running window. Installed copy only; returns how many pins were repaired.
pub fn repair_taskbar_pins() -> Result<usize, String> {
    if mode() != Mode::Installed {
        return Ok(0);
    }
    let dir = install_dir()?;
    let exe = dir.join("wintop.exe");
    repair_pins_with(&dir, || shortcut_bytes(&dir, &exe))
}

fn repair_pins_with(
    dir: &Path,
    shortcut: impl FnOnce() -> Result<Vec<u8>, String>,
) -> Result<usize, String> {
    let ours = [
        canon(
            &dir.join(crate::terminal::TERMINAL_DIR)
                .join(crate::terminal::TERMINAL_EXE),
        ),
        canon(&dir.join("wintop.exe")),
    ];
    let quick = known_folder(&windows::Win32::UI::Shell::FOLDERID_QuickLaunch)?;
    let (Some(parent), Some(name)) = (quick.parent(), quick.file_name()) else {
        return Ok(0);
    };
    let Some(quick_dir) = crate::userfile::UserDir::open(parent, &name.to_string_lossy(), false)?
    else {
        return Ok(0);
    };
    let Some(pinned) = quick_dir.sub("User Pinned", false)? else {
        return Ok(0);
    };
    let Some(bar) = pinned.sub("TaskBar", false)? else {
        return Ok(0);
    };
    let Ok(entries) = std::fs::read_dir(quick.join("User Pinned").join("TaskBar")) else {
        return Ok(0);
    };
    let stale: Vec<String> = entries
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| n.to_lowercase().ends_with(".lnk"))
        .filter(|n| {
            bar.read_bytes(n, 64 * 1024)
                .ok()
                .flatten()
                .and_then(|b| task::shortcut_target(&b))
                .is_some_and(|t| ours.contains(&canon(Path::new(&t))))
        })
        .collect();
    if stale.is_empty() {
        return Ok(0);
    }
    let bytes = shortcut()?;
    for n in &stale {
        bar.write_bytes(n, &bytes)?;
        task::notify_updated(&bar.file(n));
    }
    Ok(stale.len())
}

/// Command the taskbar stores when the running wintop window is pinned: the no-UAC `wintop` task
/// for the installed copy, the exe itself (UAC prompt) for a portable one.
pub fn relaunch_command() -> Option<String> {
    if mode() == Mode::Installed {
        Some(task_command(&crate::win::system_dir()?))
    } else {
        let exe = std::env::current_exe().ok()?;
        Some(format!("\"{}\"", exe.display()))
    }
}

/// `schtasks /run` of the `wintop` task: starts the installed copy elevated without UAC.
fn task_command(system: &Path) -> String {
    format!(
        "\"{}\" /run /tn \"{TASK}\"",
        system.join("schtasks.exe").display()
    )
}

/// Default-profile command of the portable terminal, run only when the terminal is started bare
/// and unelevated (`terminal::settings_json`): the task for the installed copy, a UAC prompt
/// (`start` goes through ShellExecute) for a portable one.
pub(crate) fn bare_terminal_command(exe: &Path, installed: bool) -> String {
    let quoted = format!("\"{}\"", exe.display());
    match crate::win::system_dir() {
        Some(sys) if installed => task_command(&sys),
        Some(sys) => format!(
            "\"{}\" /c start \"\" {quoted}",
            sys.join("cmd.exe").display()
        ),
        None => quoted,
    }
}

fn same_file(a: &Path, b: &Path) -> bool {
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(x), Ok(y)) => x == y,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::acl::unsafe_acl;
    use super::exe::{apply_portable, is_old_exe, replace_exe, swap_exe};
    use super::task::{task_xml, with_task_folder};
    use super::uninstall::other_instances;
    use super::*;

    /// The Start menu shortcut carries wintop's taskbar identity, the same one the running
    /// window gets, so a pinned shortcut and the open window are one taskbar button.
    #[test]
    fn shortcut_has_the_taskbar_identity() {
        let dir = std::env::temp_dir().join(format!("wintop-lnk-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("folder");
        let lnk = dir.join("wintop.lnk");
        let exe = std::env::current_exe().expect("exe");
        create_shortcut(&lnk, &exe).expect("shortcut");
        let id = super::task::shortcut_app_id(&lnk);
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(id.as_deref(), Some(crate::terminal::APP_USER_MODEL_ID));
    }

    /// A pin is recognized by its target, read from the bytes (the shell never opens the path):
    /// the task shortcut targets schtasks; anything that is not a shortcut has no target.
    #[test]
    fn shortcut_target_is_read_from_the_bytes() {
        let dir = std::env::temp_dir().join(format!("wintop-pin-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("folder");
        let lnk = dir.join("pin.lnk");
        let exe = std::env::current_exe().expect("exe");
        create_shortcut(&lnk, &exe).expect("shortcut");
        let bytes = std::fs::read(&lnk).expect("bytes");
        let _ = std::fs::remove_dir_all(&dir);
        let schtasks = crate::win::system_dir()
            .expect("System32")
            .join("schtasks.exe");
        let target = super::task::shortcut_target(&bytes).expect("target");
        assert_eq!(canon(Path::new(&target)), canon(&schtasks));
        assert_eq!(super::task::shortcut_target(b"not a shortcut"), None);
        assert_eq!(super::task::shortcut_target(&bytes[..40]), None);
    }

    /// The bare terminal's profile never runs the elevated exe directly: the task when
    /// installed, a ShellExecute (UAC) when portable.
    #[test]
    fn bare_terminal_command_elevates() {
        let exe = Path::new(r"C:\Program Files\wintop\wintop.exe");
        let installed = bare_terminal_command(exe, true);
        assert!(
            installed.ends_with(r#"schtasks.exe" /run /tn "wintop""#),
            "{installed}"
        );
        let portable = bare_terminal_command(exe, false);
        assert!(
            portable.ends_with(r#"cmd.exe" /c start "" "C:\Program Files\wintop\wintop.exe""#),
            "{portable}"
        );
    }

    /// Outro processo rodando o exe da pasta (uma cópia do ping.exe como wintop.exe) aparece
    /// em `other_instances`; o próprio processo e outro caminho, não.
    #[test]
    fn outras_instancias_pelo_caminho_da_imagem() {
        let dir = std::env::temp_dir().join(format!("wintop-inst-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("pasta");
        let exe = dir.join("wintop.exe");
        let ping = crate::win::system_dir().expect("System32").join("PING.EXE");
        std::fs::copy(&ping, &exe).expect("cópia");
        let mut child = std::process::Command::new(&exe)
            .args(["-n", "20", "127.0.0.1"])
            .stdout(std::process::Stdio::null())
            .spawn()
            .expect("processo");
        std::thread::sleep(std::time::Duration::from_millis(300));
        let found = other_instances(&exe);
        let other = other_instances(&dir.join("outro").join("wintop.exe"));
        let _ = child.kill();
        let _ = child.wait();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(found, vec![child.id()]);
        assert!(other.is_empty());
    }

    /// Troca do exe: o novo assume o nome e não sobram `.new` nem `.old`.
    #[test]
    fn troca_do_exe_sem_sobras() {
        let dir = std::env::temp_dir().join(format!("wintop_replace_{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("pasta");
        let (src, exe) = (dir.join("novo.bin"), dir.join("wintop.exe"));
        std::fs::write(&src, b"novo").expect("origem");
        std::fs::write(&exe, b"antigo").expect("instalado");
        replace_exe(b"novo", &exe).expect("troca");
        let left: Vec<String> = std::fs::read_dir(&dir)
            .expect("lista")
            .filter_map(|e| e.ok().map(|e| e.file_name().to_string_lossy().into_owned()))
            .collect();
        let content = std::fs::read(&exe).expect("leitura");
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(content, b"novo");
        let mut left = left;
        left.sort();
        assert_eq!(left, ["novo.bin", "wintop.exe"]);
    }

    /// Com o exe instalado em execução (aqui um ping copiado), a troca funciona: o processo
    /// aberto segue no arquivo antigo e o nome passa a ser do novo.
    #[test]
    fn troca_do_exe_em_execucao() {
        let dir = std::env::temp_dir().join(format!("wintop_running_{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("pasta");
        let exe = dir.join("wintop.exe");
        let ping = crate::win::system_dir().expect("System32").join("PING.EXE");
        std::fs::copy(&ping, &exe).expect("cópia");
        let mut child = std::process::Command::new(&exe)
            .args(["-n", "30", "127.0.0.1"])
            .stdout(std::process::Stdio::null())
            .spawn()
            .expect("processo");
        let src = dir.join("novo.bin");
        std::fs::write(&src, b"novo").expect("origem");
        let r = replace_exe(b"novo", &exe);
        let content = std::fs::read(&exe);
        let _ = child.kill();
        let _ = child.wait();
        let _ = std::fs::remove_dir_all(&dir);
        r.expect("troca com o exe aberto");
        assert_eq!(content.expect("leitura"), b"novo");
    }

    /// Programa de outro projeto que o wintop elevado executaria: numa pasta do usuário é
    /// recusado; nas instalações reais (Program Files), aceito.
    #[test]
    fn arquivo_externo_so_de_pasta_protegida() {
        let tmp = std::env::temp_dir().join(format!("wintop_trusted_{}.exe", std::process::id()));
        std::fs::write(&tmp, b"x").expect("arquivo de teste");
        let r = trusted_file(&tmp);
        let _ = std::fs::remove_file(&tmp);
        assert!(r.is_err(), "pasta temporária do usuário aceita");
        let rtss = crate::win::reg_sz_32(r"SOFTWARE\Unwinder\RTSS", "InstallPath");
        if let Some(p) = rtss.map(PathBuf::from).filter(|p| p.is_file()) {
            trusted_file(&p).expect("RTSS em Program Files");
        }
        let pawn = crate::win::system_dir()
            .and_then(|s| {
                s.parent()?
                    .parent()
                    .map(|d| d.join(r"Program Files\PawnIO\PawnIOLib.dll"))
            })
            .filter(|p| p.is_file());
        if let Some(p) = pawn {
            trusted_file(&p).expect("PawnIO em Program Files");
        }
    }

    #[test]
    fn xml_da_tarefa() {
        let exe = Path::new(r"C:\Program Files\wintop\wintop.exe");
        let term = Path::new(r"C:\Program Files\wintop\terminal\WindowsTerminal.exe");
        let args = crate::terminal::task_arguments(exe);
        let x = task_xml(term, Some(&args), "S-1-5-21-1-2-3-1001");
        assert!(x.contains("<RunLevel>HighestAvailable</RunLevel>"));
        assert!(x.contains("<LogonType>InteractiveToken</LogonType>"));
        assert!(
            x.contains("<ExecutionTimeLimit>PT0S</ExecutionTimeLimit>"),
            "sem limite de tempo"
        );
        assert!(
            x.contains(r"<Command>C:\Program Files\wintop\terminal\WindowsTerminal.exe</Command>")
        );
        assert!(x.contains(
            r"<Arguments>-w new --title wintop --suppressApplicationTitle -- &quot;C:\Program Files\wintop\wintop.exe&quot;</Arguments>"
        ));
        assert!(!x.contains("<Triggers>"), "só sob demanda");
        // Caracteres especiais do caminho e do usuário escapados.
        let y = task_xml(Path::new(r"C:\a&b<c>\w.exe"), None, "S-1&<x>");
        assert!(y.contains(r"C:\a&amp;b&lt;c&gt;\w.exe"), "{y}");
        assert!(y.contains("<UserId>S-1&amp;&lt;x&gt;</UserId>"), "{y}");
        assert!(!y.contains("<Arguments>"), "{y}");
    }

    #[test]
    fn swap_exe_rollback_em_cada_falha() {
        let log = std::cell::RefCell::new(Vec::new());
        let push = |s: &'static str| log.borrow_mut().push(s);
        // Sucesso: chama cleanup_old, não chama restore nem remove_new.
        assert!(
            swap_exe(
                || {
                    push("free");
                    Ok(())
                },
                || {
                    push("cur->old");
                    Ok(())
                },
                || {
                    push("new->cur");
                    Ok(())
                },
                || push("restore"),
                || push("rm_new"),
                || push("clean_old"),
            )
            .is_ok()
        );
        assert_eq!(*log.borrow(), ["free", "cur->old", "new->cur", "clean_old"]);

        // Falha em free_old: só remove_new.
        log.borrow_mut().clear();
        assert!(
            swap_exe(
                || Err("busy".into()),
                || {
                    push("cur->old");
                    Ok(())
                },
                || Ok(()),
                || push("restore"),
                || push("rm_new"),
                || push("clean_old"),
            )
            .is_err()
        );
        assert_eq!(*log.borrow(), ["rm_new"]);

        // Falha em move_current_to_old: só remove_new.
        log.borrow_mut().clear();
        assert!(
            swap_exe(
                || Ok(()),
                || Err("locked".into()),
                || {
                    push("new->cur");
                    Ok(())
                },
                || push("restore"),
                || push("rm_new"),
                || push("clean_old"),
            )
            .is_err()
        );
        assert_eq!(*log.borrow(), ["rm_new"]);

        // Falha em move_new_to_current: restaura old e remove new.
        log.borrow_mut().clear();
        assert!(
            swap_exe(
                || Ok(()),
                || Ok(()),
                || Err("rename".into()),
                || push("restore"),
                || push("rm_new"),
                || push("clean_old"),
            )
            .is_err()
        );
        assert_eq!(*log.borrow(), ["restore", "rm_new"]);
    }

    #[test]
    fn acl_da_system32_e_segura_e_a_da_pasta_do_usuario_nao() {
        let sys = crate::win::system_dir().expect("System32");
        assert_eq!(unsafe_acl(&sys).expect("acl"), Vec::<String>::new());
        // Program Files (a pasta pai da instalação) também.
        let pf = install_dir().expect("Program Files");
        assert_eq!(
            unsafe_acl(pf.parent().expect("pai")).expect("acl"),
            Vec::<String>::new()
        );
        let mine = std::env::temp_dir().join(format!("wintop_acl_{}", std::process::id()));
        std::fs::create_dir_all(&mine).expect("pasta");
        let p = unsafe_acl(&mine).expect("acl");
        let _ = std::fs::remove_dir_all(&mine);
        assert!(!p.is_empty(), "pasta do usuário é gravável sem elevação");
    }

    /// Conexão somente leitura ao Agendador de Tarefas via COM (`ITaskService`), sem alterar
    /// nenhuma tarefa (valida que o binding COM e a inicialização funcionam sem elevação).
    #[test]
    #[expect(unsafe_code, reason = "test-only: reads ITaskFolder::Path through COM")]
    fn task_scheduler_com_conecta_na_pasta_raiz() {
        with_task_folder("connect", |folder| {
            // SAFETY: `folder` é um `ITaskFolder` válido retornado por `GetFolder("\\")`.
            let path = unsafe { folder.Path()? };
            assert_eq!(path, "\\");
            Ok(())
        })
        .expect("ITaskService conectado");
    }

    /// Troca portátil com o exe em execução (uma cópia do ping.exe rodando como wintop.exe), na
    /// pasta criada por este processo (elevado na CI: dono Administradores, aceito na pasta do
    /// exe): o atual vira `.old`, o novo assume o nome travado contra troca até o reinício, os
    /// módulos são gravados; uma segunda troca com o `.old` ainda em uso o põe de lado com nome
    /// único, e a limpeza da partida apaga as sobras.
    #[test]
    fn troca_portatil_com_exe_aberto() {
        let tmp = std::env::temp_dir().join(format!("wintop-upd-{}", std::process::id()));
        let dir = tmp.join("wintop-port");
        std::fs::create_dir_all(&dir).unwrap();
        let ping = crate::win::system_dir().unwrap().join("PING.EXE");
        std::fs::copy(&ping, dir.join("wintop.exe")).unwrap();
        let mut child = std::process::Command::new(dir.join("wintop.exe"))
            .args(["-n", "30", "127.0.0.1"])
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let modules = vec![("AMDFamily17.bin".into(), b"mod".to_vec())];
        let r = apply_portable(&dir, b"MZnew", &modules, &[]);
        if r.is_err() {
            let _ = child.kill();
        }
        let pending = r.unwrap();
        assert_eq!(pending.exe(), dir.join("wintop.exe"));
        assert_eq!(std::fs::read(dir.join("wintop.exe")).unwrap(), b"MZnew");
        assert!(dir.join("wintop.exe.old").is_file());
        assert_eq!(
            std::fs::read(dir.join("modules").join("AMDFamily17.bin")).unwrap(),
            b"mod"
        );
        // Travado até o reinício: nem gravar nem renomear o exe novo.
        assert!(
            std::fs::OpenOptions::new()
                .write(true)
                .open(dir.join("wintop.exe"))
                .is_err()
        );
        assert!(std::fs::rename(dir.join("wintop.exe"), dir.join("x.exe")).is_err());
        drop(pending);
        // Segunda troca com o .old ainda em execução.
        let r = apply_portable(&dir, b"MZnew2", &[], &[]);
        let _ = child.kill();
        let _ = child.wait();
        drop(r.unwrap());
        assert_eq!(std::fs::read(dir.join("wintop.exe")).unwrap(), b"MZnew2");
        let names = || -> Vec<String> {
            std::fs::read_dir(&dir)
                .unwrap()
                .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
                .collect()
        };
        let n = names();
        assert!(
            n.iter().any(|x| x != "wintop.exe.old" && is_old_exe(x)),
            "{n:?}"
        );
        assert!(
            !n.iter()
                .any(|x| x.ends_with(".tmp") || x.ends_with(".new") || x.ends_with(".pin")),
            "{n:?}"
        );
        // Partida seguinte: sobras apagadas.
        remove_stale_old(&Mode::Portable(dir.clone()));
        let n = names();
        assert!(!n.iter().any(|x| is_old_exe(x)), "{n:?}");
        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// Portable update with a complete `terminal/` payload writes nested allowlist files,
    /// `.portable`, `VERSION`, and a hardened `settings/settings.json` pointing to `dir/wintop.exe`,
    /// skips binary rewrites when `VERSION` already matches, and cleans `*.old` leftovers on start.
    #[test]
    fn portable_update_installs_terminal_and_cleans_stale_old() {
        let tmp = std::env::temp_dir().join(format!("wintop-term-upd-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let dir = tmp.join("port");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("wintop.exe"), b"MZold").unwrap();

        let mut term: Vec<(String, Vec<u8>)> = crate::terminal::WT_ZIP_ALLOWLIST
            .iter()
            .map(|&rel| {
                let bytes = if rel.ends_with(".exe") {
                    b"MZwt".to_vec()
                } else {
                    b"payload".to_vec()
                };
                (rel.to_string(), bytes)
            })
            .collect();
        term.push((
            crate::terminal::VERSION_FILE.to_string(),
            format!("{}\n", crate::terminal::WT_VERSION).into_bytes(),
        ));

        let pending = apply_portable(&dir, b"MZnew", &[], &term).expect("portable update");
        drop(pending);

        let tdir = dir.join(crate::terminal::TERMINAL_DIR);
        assert!(tdir.join(crate::terminal::PORTABLE_MARKER).is_file());
        assert_eq!(
            std::fs::read_to_string(tdir.join(crate::terminal::VERSION_FILE))
                .unwrap()
                .trim(),
            crate::terminal::WT_VERSION
        );
        assert!(
            tdir.join(r"Microsoft.UI.Xaml\Assets\NoiseAsset_256x256_PNG.png")
                .is_file()
        );
        let settings = std::fs::read_to_string(tdir.join(r"settings\settings.json")).unwrap();
        assert!(settings.contains(r#""showTabsInTitlebar": false"#));
        assert!(settings.contains(r#""experimental.detectURLs": false"#));

        // Same version, marker gone: written again without touching the binaries.
        std::fs::remove_file(tdir.join(crate::terminal::PORTABLE_MARKER)).unwrap();
        let dll = tdir.join("TerminalApp.dll");
        std::fs::write(&dll, b"kept").unwrap();
        drop(apply_portable(&dir, b"MZnew2", &[], &term).expect("second portable update"));
        assert!(tdir.join(crate::terminal::PORTABLE_MARKER).is_file());
        assert_eq!(std::fs::read(&dll).unwrap(), b"kept");

        // Leftover `*.old` inside `terminal/` is cleaned up on the next launch.
        let leftover = tdir.join("TerminalApp.dll.old");
        std::fs::write(&leftover, b"stale").unwrap();
        remove_stale_old(&Mode::Portable(dir));
        assert!(!leftover.exists());

        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// O exe travado pelo `hold` (sem compartilhar escrita nem exclusão) ainda abre como processo:
    /// o `relaunch` cria o filho com a trava posta.
    #[test]
    fn exe_travado_ainda_executa() {
        let dir = std::env::temp_dir().join(format!("wintop-hold-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let ping = crate::win::system_dir().unwrap().join("PING.EXE");
        let bytes = std::fs::read(&ping).unwrap();
        std::fs::write(dir.join("wintop.exe"), &bytes).unwrap();
        let d = crate::userfile::UserDir::open_exe_dir(&dir).unwrap();
        assert!(
            d.hold("wintop.exe", b"outro").is_err(),
            "conteúdo diferente aceito"
        );
        let held = d.hold("wintop.exe", &bytes).unwrap();
        let st = std::process::Command::new(dir.join("wintop.exe"))
            .args(["-n", "1", "127.0.0.1"])
            .stdout(std::process::Stdio::null())
            .status();
        drop(held);
        drop(d);
        let _ = std::fs::remove_dir_all(&dir);
        assert!(st.unwrap().success());
    }

    #[test]
    fn nomes_das_sobras_old() {
        assert!(is_old_exe("wintop.exe.old"));
        assert!(is_old_exe("WINTOP.EXE.12.345.old"));
        assert!(!is_old_exe("wintop.exe"));
        assert!(!is_old_exe("wintop.exe.new"));
        assert!(!is_old_exe("config.old"));
        assert!(!is_old_exe("wintop.exe.1.old"));
        assert!(!is_old_exe("wintop.exe.a.b.old"));
        assert!(!is_old_exe("wintop.exe..1.old"));
    }
}
