//! Controle sob demanda de afinidade de CPU e prioridade de processos (aba Processos).
//!
//! A listagem contínua da aba Processos continua 100% sem handles (`SystemProcessInformation`).
//! Este módulo só abre um processo quando o usuário pede explicitamente para consultar ou alterar
//! afinidade/prioridade, com privilégio mínimo (`PROCESS_QUERY_LIMITED_INFORMATION` na leitura;
//! `PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SET_INFORMATION` na escrita), validando antes:
//! - não ser processo crítico do sistema (`pid <= 4` ou `CRITICAL`);
//! - não ser o jogo ativo nem processo com hook do RTSS (regra anticheat);
//! - identidade atual (`pid + name + create`) para evitar PID reaproveitado.

use std::collections::{HashMap, HashSet, VecDeque};
use std::os::windows::io::AsRawHandle;

use windows::Win32::Foundation::{ERROR_ACCESS_DENIED, ERROR_INSUFFICIENT_BUFFER, HANDLE};
use windows::Win32::System::Threading::{
    ABOVE_NORMAL_PRIORITY_CLASS, BELOW_NORMAL_PRIORITY_CLASS, GetPriorityClass,
    GetProcessAffinityMask, GetProcessGroupAffinity, HIGH_PRIORITY_CLASS, IDLE_PRIORITY_CLASS,
    NORMAL_PRIORITY_CLASS, OpenProcess, PROCESS_ACCESS_RIGHTS, PROCESS_CREATION_FLAGS,
    PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SET_INFORMATION, REALTIME_PRIORITY_CLASS,
    SetPriorityClass, SetProcessAffinityMask,
};

use super::procs::{identities_now, identity_of, is_critical};
use crate::model::Proc;
use crate::win::own;

const ANTICHEAT_SKIP: &str = "skipped: 3D app hooked by RTSS (anticheat safety)";

/// Identidade estável de um processo alvo (PID + nome + instante de criação FILETIME).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProcTarget {
    pub pid: u32,
    pub name: String,
    pub create: u64,
}

impl From<&Proc> for ProcTarget {
    fn from(p: &Proc) -> Self {
        Self {
            pid: p.pid,
            name: p.name.clone(),
            create: p.create,
        }
    }
}

/// Afinidade lida de um processo no grupo atual.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AffinityInfo {
    /// Máscara de processadores lógicos permitidos ao processo.
    pub process_mask: u64,
    /// Máscara de processadores lógicos disponíveis no sistema (grupo atual).
    pub system_mask: u64,
    /// Quantos grupos de processadores o processo ocupa (1 na maioria das máquinas até 64 threads).
    pub group_count: u16,
}

/// Classe de prioridade do processo no Windows (na ordem do Task Manager, da mais alta à mais baixa).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Priority {
    Realtime,
    High,
    AboveNormal,
    Normal,
    BelowNormal,
    Idle,
}

impl Priority {
    pub const ALL: [Self; 6] = [
        Self::Realtime,
        Self::High,
        Self::AboveNormal,
        Self::Normal,
        Self::BelowNormal,
        Self::Idle,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Realtime => "Realtime",
            Self::High => "High",
            Self::AboveNormal => "Above normal",
            Self::Normal => "Normal",
            Self::BelowNormal => "Below normal",
            Self::Idle => "Low",
        }
    }

    pub const fn description(self) -> &'static str {
        match self {
            Self::Realtime => "highest; may freeze the system",
            Self::High => "above standard apps",
            Self::AboveNormal => "higher than standard",
            Self::Normal => "default priority",
            Self::BelowNormal => "lower than standard",
            Self::Idle => "runs only when idle",
        }
    }

    pub const fn to_win32(self) -> PROCESS_CREATION_FLAGS {
        match self {
            Self::Realtime => REALTIME_PRIORITY_CLASS,
            Self::High => HIGH_PRIORITY_CLASS,
            Self::AboveNormal => ABOVE_NORMAL_PRIORITY_CLASS,
            Self::Normal => NORMAL_PRIORITY_CLASS,
            Self::BelowNormal => BELOW_NORMAL_PRIORITY_CLASS,
            Self::Idle => IDLE_PRIORITY_CLASS,
        }
    }

    pub const fn from_win32(raw: u32) -> Option<Self> {
        match PROCESS_CREATION_FLAGS(raw) {
            REALTIME_PRIORITY_CLASS => Some(Self::Realtime),
            HIGH_PRIORITY_CLASS => Some(Self::High),
            ABOVE_NORMAL_PRIORITY_CLASS => Some(Self::AboveNormal),
            NORMAL_PRIORITY_CLASS => Some(Self::Normal),
            BELOW_NORMAL_PRIORITY_CLASS => Some(Self::BelowNormal),
            IDLE_PRIORITY_CLASS => Some(Self::Idle),
            _ => None,
        }
    }
}

/// Resultado da aplicação em um processo ou em toda uma subárvore.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BatchOutcome {
    pub total: usize,
    pub updated: usize,
    pub protected: usize,
    pub skipped_anticheat: usize,
    pub gone: usize,
    pub failed: usize,
    pub first_err: Option<String>,
}

impl BatchOutcome {
    /// Mensagem curta para o toast e se deve aparecer como erro (`err = true`).
    pub fn toast(
        &self,
        kind: &str,
        detail: &str,
        single_name: Option<(&str, u32)>,
    ) -> (String, bool) {
        if self.total == 1 {
            if self.updated == 1 {
                if let Some((name, pid)) = single_name {
                    return (format!("{kind}: {name} (PID {pid}) · {detail}"), false);
                }
                return (format!("{kind}: {detail}"), false);
            }
            if let Some(err) = &self.first_err {
                return (err.clone(), true);
            }
            if self.skipped_anticheat > 0 {
                return (ANTICHEAT_SKIP.to_string(), true);
            }
            if self.protected > 0 {
                return ("protected".to_string(), true);
            }
            if self.gone > 0 {
                return ("process changed: select it again".to_string(), true);
            }
            return (format!("{kind}: failed"), true);
        }

        let mut skipped = Vec::new();
        if self.protected > 0 {
            skipped.push(format!("{} protected", self.protected));
        }
        if self.skipped_anticheat > 0 {
            skipped.push(format!("{} anticheat", self.skipped_anticheat));
        }
        if self.gone > 0 {
            skipped.push(format!("{} exited", self.gone));
        }
        if self.failed > 0 {
            skipped.push(format!("{} failed", self.failed));
        }

        if self.updated == 0 {
            let reason = if skipped.is_empty() {
                self.first_err.clone().unwrap_or_else(|| "failed".into())
            } else {
                skipped.join(", ")
            };
            return (format!("no process updated ({reason})"), true);
        }

        let base = format!(
            "{kind}: {}/{} processes · {detail}",
            self.updated, self.total
        );
        if skipped.is_empty() {
            (base, false)
        } else {
            (format!("{base} ({})", skipped.join(", ")), false)
        }
    }
}

/// Coleta `root` e toda a sua subárvore de descendentes válidos em `list` (mesma regra de
/// parentesco de `procs_tab::tree`: o pai precisa ter sido criado antes ou junto do filho).
pub fn subtree_targets(list: &[Proc], root: &Proc) -> Vec<ProcTarget> {
    let by_pid: HashMap<u32, &Proc> = list.iter().map(|p| (p.pid, p)).collect();
    let mut children: HashMap<u32, Vec<&Proc>> = HashMap::new();
    for p in list {
        if let Some(parent) = by_pid.get(&p.parent)
            && parent.pid != p.pid
            && parent.create <= p.create
        {
            children.entry(parent.pid).or_default().push(p);
        }
    }
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let mut queue = VecDeque::new();
    seen.insert(root.pid);
    queue.push_back(root);
    while let Some(cur) = queue.pop_front() {
        out.push(ProcTarget::from(cur));
        if let Some(kids) = children.get(&cur.pid) {
            for &kid in kids {
                if seen.insert(kid.pid) {
                    queue.push_back(kid);
                }
            }
        }
    }
    out
}

/// Verifica se `pid` é o jogo ativo ou está enganchado pelo RTSS.
fn collect_anticheat_pids(protected: &[u32]) -> HashSet<u32> {
    let mut set: HashSet<u32> = protected.iter().copied().collect();
    // Se o RTSS estiver rodando, relê a Shared Memory agora para pegar apps 3D recém-abertos.
    if let Ok(now) = super::rtss::hooked_now() {
        set.extend(now);
    }
    set
}

#[expect(
    clippy::disallowed_methods,
    reason = "pedido explícito do usuário na aba Processos; acesso mínimo após validar anticheat, críticos e identidade"
)]
fn open_minimal(
    pid: u32,
    access: PROCESS_ACCESS_RIGHTS,
) -> Result<std::os::windows::io::OwnedHandle, windows::core::Error> {
    // SAFETY: PID numérico; o handle retornado passa imediatamente para `own`.
    let raw = unsafe { OpenProcess(access, false, pid) }?;
    // SAFETY: OpenProcess teve sucesso; handle válido e sem outro dono.
    Ok(unsafe { own(raw) })
}

fn is_access_denied(e: &windows::core::Error) -> bool {
    e.code() == ERROR_ACCESS_DENIED.to_hresult()
}

/// Número de grupos de processadores que o processo ocupa (1 na maioria dos PCs).
fn query_group_count(h: HANDLE) -> u16 {
    let mut count = 0u16;
    // SAFETY: consulta de tamanho (`GroupCount = 0`, ponteiro nulo permitido pela API).
    let ok = unsafe { GetProcessGroupAffinity(h, &raw mut count, std::ptr::null_mut()) }.as_bool();
    if ok || windows::core::Error::from_thread().code() == ERROR_INSUFFICIENT_BUFFER.to_hresult() {
        count.max(1)
    } else {
        1
    }
}

/// Lê a afinidade de CPU atual de um processo sob demanda (ao abrir o balão de afinidade).
pub fn read_affinity(target: &ProcTarget, protected: &[u32]) -> Result<AffinityInfo, String> {
    if is_critical(target.pid, &target.name) {
        return Err(format!("{} is a critical system process", target.name));
    }
    let anticheat = collect_anticheat_pids(protected);
    if anticheat.contains(&target.pid) {
        return Err(ANTICHEAT_SKIP.into());
    }
    match identity_of(target.pid)? {
        Some((n, c)) if n == target.name && c == target.create => {}
        Some(_) => return Err("process changed: select it again".into()),
        None => {
            return Err(format!(
                "{} (PID {}) already exited",
                target.name, target.pid
            ));
        }
    }
    let owned = match open_minimal(target.pid, PROCESS_QUERY_LIMITED_INFORMATION) {
        Ok(h) => h,
        Err(e) if is_access_denied(&e) => {
            return Err(format!("{} (PID {}): protected", target.name, target.pid));
        }
        Err(e) => return Err(format!("open {} (PID {}): {e}", target.name, target.pid)),
    };
    let h = HANDLE(owned.as_raw_handle());
    let mut proc_mask = 0usize;
    let mut sys_mask = 0usize;
    // SAFETY: `h` tem `PROCESS_QUERY_LIMITED_INFORMATION`; ponteiros locais válidos.
    unsafe { GetProcessAffinityMask(h, &raw mut proc_mask, &raw mut sys_mask) }.map_err(|e| {
        if is_access_denied(&e) {
            format!("{} (PID {}): protected", target.name, target.pid)
        } else {
            format!("GetProcessAffinityMask: {e}")
        }
    })?;
    let group_count = query_group_count(h);
    if proc_mask == 0 && group_count > 1 {
        return Err(format!(
            "{} spans {group_count} processor groups (multi-group affinity unsupported)",
            target.name
        ));
    }
    if sys_mask == 0 {
        return Err("system affinity mask is empty".into());
    }
    Ok(AffinityInfo {
        process_mask: proc_mask as u64,
        system_mask: sys_mask as u64,
        group_count,
    })
}

/// Lê a classe de prioridade atual de um processo sob demanda (ao abrir o balão de prioridade).
pub fn read_priority(target: &ProcTarget, protected: &[u32]) -> Result<Priority, String> {
    if is_critical(target.pid, &target.name) {
        return Err(format!("{} is a critical system process", target.name));
    }
    let anticheat = collect_anticheat_pids(protected);
    if anticheat.contains(&target.pid) {
        return Err(ANTICHEAT_SKIP.into());
    }
    match identity_of(target.pid)? {
        Some((n, c)) if n == target.name && c == target.create => {}
        Some(_) => return Err("process changed: select it again".into()),
        None => {
            return Err(format!(
                "{} (PID {}) already exited",
                target.name, target.pid
            ));
        }
    }
    let owned = match open_minimal(target.pid, PROCESS_QUERY_LIMITED_INFORMATION) {
        Ok(h) => h,
        Err(e) if is_access_denied(&e) => {
            return Err(format!("{} (PID {}): protected", target.name, target.pid));
        }
        Err(e) => return Err(format!("open {} (PID {}): {e}", target.name, target.pid)),
    };
    let h = HANDLE(owned.as_raw_handle());
    // SAFETY: `h` tem `PROCESS_QUERY_LIMITED_INFORMATION`.
    let raw = unsafe { GetPriorityClass(h) };
    if raw == 0 {
        let err = windows::core::Error::from_thread();
        return Err(if is_access_denied(&err) {
            format!("{} (PID {}): protected", target.name, target.pid)
        } else {
            format!("GetPriorityClass: {err}")
        });
    }
    Priority::from_win32(raw).ok_or_else(|| format!("unknown priority class: 0x{raw:X}"))
}

/// Aplica a máscara de afinidade `mask` a um ou mais alvos (processo único ou árvore).
pub fn apply_affinity(targets: &[ProcTarget], mask: u64, protected: &[u32]) -> BatchOutcome {
    let mut out = BatchOutcome {
        total: targets.len(),
        ..Default::default()
    };
    if mask == 0 {
        out.failed = targets.len();
        out.first_err = Some("select at least one CPU thread".into());
        return out;
    }
    let ids = match identities_now() {
        Ok(m) => m,
        Err(e) => {
            out.failed = targets.len();
            out.first_err = Some(e);
            return out;
        }
    };
    let anticheat = collect_anticheat_pids(protected);
    let access = PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SET_INFORMATION;

    for t in targets {
        if is_critical(t.pid, &t.name) {
            out.protected += 1;
            out.first_err
                .get_or_insert_with(|| format!("{} is a critical system process", t.name));
            continue;
        }
        if anticheat.contains(&t.pid) {
            out.skipped_anticheat += 1;
            out.first_err
                .get_or_insert_with(|| ANTICHEAT_SKIP.to_string());
            continue;
        }
        match ids.get(&t.pid) {
            Some((n, c)) if *n == t.name && *c == t.create => {}
            Some(_) => {
                out.gone += 1;
                out.first_err
                    .get_or_insert_with(|| "process changed: select it again".into());
                continue;
            }
            None => {
                out.gone += 1;
                out.first_err
                    .get_or_insert_with(|| format!("{} (PID {}) already exited", t.name, t.pid));
                continue;
            }
        }
        let owned = match open_minimal(t.pid, access) {
            Ok(h) => h,
            Err(e) if is_access_denied(&e) => {
                out.protected += 1;
                out.first_err
                    .get_or_insert_with(|| format!("{} (PID {}): protected", t.name, t.pid));
                continue;
            }
            Err(e) => {
                out.failed += 1;
                out.first_err
                    .get_or_insert_with(|| format!("open {} (PID {}): {e}", t.name, t.pid));
                continue;
            }
        };
        let h = HANDLE(owned.as_raw_handle());
        let mut cur_mask = 0usize;
        let mut sys_mask = 0usize;
        // SAFETY: `h` tem `PROCESS_QUERY_LIMITED_INFORMATION`.
        if let Err(e) = unsafe { GetProcessAffinityMask(h, &raw mut cur_mask, &raw mut sys_mask) } {
            if is_access_denied(&e) {
                out.protected += 1;
                out.first_err
                    .get_or_insert_with(|| format!("{} (PID {}): protected", t.name, t.pid));
            } else {
                out.failed += 1;
                out.first_err
                    .get_or_insert_with(|| format!("GetProcessAffinityMask: {e}"));
            }
            continue;
        }
        let effective = (mask as usize) & sys_mask;
        if effective == 0 {
            out.failed += 1;
            out.first_err
                .get_or_insert_with(|| "selected CPUs are outside the system mask".into());
            continue;
        }
        // SAFETY: `h` tem `PROCESS_SET_INFORMATION`; `effective` é subconjunto não-vazio de `sys_mask`.
        match unsafe { SetProcessAffinityMask(h, effective) } {
            Ok(()) => out.updated += 1,
            Err(e) if is_access_denied(&e) => {
                out.protected += 1;
                out.first_err
                    .get_or_insert_with(|| format!("{} (PID {}): protected", t.name, t.pid));
            }
            Err(e) => {
                out.failed += 1;
                out.first_err
                    .get_or_insert_with(|| format!("SetProcessAffinityMask: {e}"));
            }
        }
    }
    out
}

/// Aplica a classe de prioridade `priority` a um ou mais alvos (processo único ou árvore).
pub fn apply_priority(
    targets: &[ProcTarget],
    priority: Priority,
    protected: &[u32],
) -> BatchOutcome {
    let mut out = BatchOutcome {
        total: targets.len(),
        ..Default::default()
    };
    let ids = match identities_now() {
        Ok(m) => m,
        Err(e) => {
            out.failed = targets.len();
            out.first_err = Some(e);
            return out;
        }
    };
    let anticheat = collect_anticheat_pids(protected);
    let access = PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SET_INFORMATION;

    for t in targets {
        if is_critical(t.pid, &t.name) {
            out.protected += 1;
            out.first_err
                .get_or_insert_with(|| format!("{} is a critical system process", t.name));
            continue;
        }
        if anticheat.contains(&t.pid) {
            out.skipped_anticheat += 1;
            out.first_err
                .get_or_insert_with(|| ANTICHEAT_SKIP.to_string());
            continue;
        }
        match ids.get(&t.pid) {
            Some((n, c)) if *n == t.name && *c == t.create => {}
            Some(_) => {
                out.gone += 1;
                out.first_err
                    .get_or_insert_with(|| "process changed: select it again".into());
                continue;
            }
            None => {
                out.gone += 1;
                out.first_err
                    .get_or_insert_with(|| format!("{} (PID {}) already exited", t.name, t.pid));
                continue;
            }
        }
        let owned = match open_minimal(t.pid, access) {
            Ok(h) => h,
            Err(e) if is_access_denied(&e) => {
                out.protected += 1;
                out.first_err
                    .get_or_insert_with(|| format!("{} (PID {}): protected", t.name, t.pid));
                continue;
            }
            Err(e) => {
                out.failed += 1;
                out.first_err
                    .get_or_insert_with(|| format!("open {} (PID {}): {e}", t.name, t.pid));
                continue;
            }
        };
        let h = HANDLE(owned.as_raw_handle());
        // SAFETY: `h` tem `PROCESS_SET_INFORMATION`; `priority.to_win32()` é uma classe válida.
        match unsafe { SetPriorityClass(h, priority.to_win32()) } {
            Ok(()) => out.updated += 1,
            Err(e) if is_access_denied(&e) => {
                out.protected += 1;
                out.first_err
                    .get_or_insert_with(|| format!("{} (PID {}): protected", t.name, t.pid));
            }
            Err(e) => {
                out.failed += 1;
                out.first_err
                    .get_or_insert_with(|| format!("SetPriorityClass: {e}"));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_proc(pid: u32, parent: u32, create: u64, name: &str) -> Proc {
        Proc {
            pid,
            parent,
            name: name.into(),
            create,
            cpu: 0.0,
            mem: 0,
            commit: 0,
            threads: 1,
            handles: 1,
            io_read: 0.0,
            io_write: 0.0,
        }
    }

    #[test]
    fn subarvore_inclui_descendentes_e_ignora_pid_reaproveitado() {
        let list = vec![
            mk_proc(100, 4, 10, "root.exe"),
            mk_proc(200, 100, 20, "child_a.exe"),
            mk_proc(201, 100, 25, "child_b.exe"),
            mk_proc(300, 200, 30, "grandchild.exe"),
            // Criado ANTES de 100 (PID 100 foi reaproveitado): não é filho de 100.
            mk_proc(400, 100, 5, "older.exe"),
            mk_proc(500, 4, 40, "unrelated.exe"),
        ];
        let sub = subtree_targets(&list, &list[0]);
        let pids: Vec<u32> = sub.iter().map(|t| t.pid).collect();
        assert_eq!(pids, vec![100, 200, 201, 300]);
    }

    #[test]
    fn recusa_criticos_e_anticheat_sem_abrir() {
        let sys = ProcTarget {
            pid: 4,
            name: "System".into(),
            create: 0,
        };
        assert!(read_affinity(&sys, &[]).unwrap_err().contains("critical"));
        assert!(read_priority(&sys, &[]).unwrap_err().contains("critical"));

        let csrss = ProcTarget {
            pid: 500,
            name: "CSRSS.EXE".into(),
            create: 1,
        };
        assert!(read_affinity(&csrss, &[]).unwrap_err().contains("critical"));

        let game = ProcTarget {
            pid: 4242,
            name: "game.exe".into(),
            create: 100,
        };
        assert!(
            read_affinity(&game, &[4242])
                .unwrap_err()
                .contains("anticheat")
        );
        assert!(
            read_priority(&game, &[4242])
                .unwrap_err()
                .contains("anticheat")
        );
        let res = apply_affinity(std::slice::from_ref(&game), 0x3, &[4242]);
        assert_eq!(res.updated, 0);
        assert_eq!(res.skipped_anticheat, 1);
        let res = apply_priority(&[game], Priority::High, &[4242]);
        assert_eq!(res.updated, 0);
        assert_eq!(res.skipped_anticheat, 1);
    }

    #[test]
    fn roundtrip_afinidade_e_prioridade_em_processo_filho() {
        let ping = crate::win::system_dir().expect("System32").join("PING.EXE");
        let mut child = std::process::Command::new(&ping)
            .args(["-n", "30", "127.0.0.1"])
            .stdout(std::process::Stdio::null())
            .spawn()
            .expect("ping");
        let pid = child.id();
        let (name, create) = identity_of(pid).expect("lista").expect("ping na lista");
        let target = ProcTarget { pid, name, create };

        // Afinidade: lê, restringe ao 1º bit válido, relê e valida.
        let info = read_affinity(&target, &[]).expect("lê afinidade");
        assert!(info.system_mask != 0 && info.process_mask != 0);
        let first_bit = 1u64 << info.system_mask.trailing_zeros();
        let res = apply_affinity(std::slice::from_ref(&target), first_bit, &[]);
        assert_eq!(res.updated, 1, "{res:?}");
        let after = read_affinity(&target, &[]).expect("relê afinidade");
        assert_eq!(after.process_mask, first_bit);

        // Máscara vazia é recusada.
        let empty = apply_affinity(std::slice::from_ref(&target), 0, &[]);
        assert_eq!(empty.updated, 0);
        assert_eq!(empty.failed, 1);

        // Prioridade: lê a herdada (no runner do CI pode ser BelowNormal), troca para outra classe
        // que não exige elevação (`BelowNormal` ou `Idle`), relê e valida.
        let orig = read_priority(&target, &[]).expect("lê prioridade");
        let next = if orig == Priority::BelowNormal {
            Priority::Idle
        } else {
            Priority::BelowNormal
        };
        let res = apply_priority(std::slice::from_ref(&target), next, &[]);
        assert_eq!(res.updated, 1, "{res:?}");
        assert_eq!(read_priority(&target, &[]).expect("relê prioridade"), next);

        // Identidade incorreta é recusada sem tocar no processo.
        let wrong = ProcTarget {
            create: create + 1,
            ..target
        };
        assert!(
            read_priority(&wrong, &[])
                .unwrap_err()
                .contains("process changed")
        );
        let res = apply_priority(&[wrong], Priority::Idle, &[]);
        assert_eq!(res.updated, 0);
        assert_eq!(res.gone, 1);

        let _ = child.kill();
        let _ = child.wait();
    }

    #[test]
    fn prioridades_convertem_ida_e_volta() {
        for p in Priority::ALL {
            assert_eq!(Priority::from_win32(p.to_win32().0), Some(p));
        }
        assert_eq!(Priority::from_win32(0), None);
    }

    #[test]
    fn toast_resumo_de_lote() {
        let ok_tree = BatchOutcome {
            total: 4,
            updated: 4,
            ..Default::default()
        };
        assert_eq!(
            ok_tree.toast("affinity updated", "8/16 CPUs", None),
            ("affinity updated: 4/4 processes · 8/16 CPUs".into(), false)
        );
        let partial = BatchOutcome {
            total: 5,
            updated: 3,
            protected: 1,
            gone: 1,
            ..Default::default()
        };
        assert_eq!(
            partial.toast("priority updated", "High", None),
            (
                "priority updated: 3/5 processes · High (1 protected, 1 exited)".into(),
                false
            )
        );
        let blocked = BatchOutcome {
            total: 2,
            protected: 1,
            skipped_anticheat: 1,
            ..Default::default()
        };
        assert_eq!(
            blocked.toast("affinity updated", "4/16 CPUs", None),
            ("no process updated (1 protected, 1 anticheat)".into(), true)
        );
    }
}
