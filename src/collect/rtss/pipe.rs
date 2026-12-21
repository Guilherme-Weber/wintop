//! Servidor overlapped do named pipe \\.\pipe\RTSS_Frametime (8 instâncias com DACL restrita).

use std::os::windows::io::{AsRawHandle, OwnedHandle};
use std::time::Instant;

use windows::Win32::Foundation::{
    ERROR_IO_PENDING, ERROR_MORE_DATA, ERROR_NO_DATA, ERROR_OPERATION_ABORTED,
    ERROR_PIPE_CONNECTED, HANDLE, WAIT_OBJECT_0,
};
use windows::Win32::Security::SECURITY_ATTRIBUTES;
use windows::Win32::Storage::FileSystem::{
    FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED, FILE_FLAGS_AND_ATTRIBUTES,
    PIPE_ACCESS_DUPLEX, ReadFile,
};
use windows::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
use windows::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_READMODE_MESSAGE,
    PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_MESSAGE, PIPE_WAIT,
};
use windows::Win32::System::Threading::{
    CreateEventW, ResetEvent, SetEvent, WaitForMultipleObjects, WaitForSingleObject,
};
use windows::core::PCWSTR;

use crate::win::{own, wide};

/// Decodifica registros completos de 8 bytes `(app, frametime_us)` do protocolo do pipe.
/// A sobra de uma mensagem partida (`ERROR_MORE_DATA`) fica em `carry`; sobra numa mensagem
/// completa (malformada) é descartada.
pub(super) fn decode_records(
    carry: &mut Vec<u8>,
    data: &[u8],
    complete: bool,
    mut on_record: impl FnMut(u32, u32),
) {
    let mut emit = |recs: &[[u8; 8]]| {
        for rec in recs {
            let app = u32::from_le_bytes([rec[0], rec[1], rec[2], rec[3]]);
            let us = u32::from_le_bytes([rec[4], rec[5], rec[6], rec[7]]);
            on_record(app, us);
        }
    };
    // Usual case (no split message pending): records straight from `data`, no copy.
    if carry.is_empty() {
        let (recs, rest) = data.as_chunks::<8>();
        emit(recs);
        if !complete {
            carry.extend_from_slice(rest);
        }
        return;
    }
    carry.extend_from_slice(data);
    let whole = carry.len() / 8 * 8;
    emit(carry[..whole].as_chunks::<8>().0);
    carry.drain(..whole);
    if complete {
        carry.clear();
    }
}

// --- Pipe ---

const INSTANCES: usize = 8;
/// Buffer de leitura por instância: 512 registros de 8 bytes por leitura (mensagens maiores
/// chegam em partes, com ERROR_MORE_DATA).
const BUF: usize = 4 * 1024;
/// Conclusões de leitura atendidas por período: acima disso o pipe espera o próximo período
/// (um cliente inundando não prende a thread num laço).
const MAX_SIGNALS_PER_PUMP: u32 = 1024;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Pending {
    None,
    Connect,
    /// Cliente conectou antes do `ConnectNamedPipe`: evento sinalizado à mão.
    Connected,
    /// Rearmar a conexão no próximo ciclo (ex.: `ERROR_NO_DATA`), sem recursão.
    Rearm,
    Read,
}

/// Uma instância do pipe. `ov` e `buf` em Box: o endereço não muda com I/O pendente. Toda
/// conclusão passa pelo evento e é tratada no laço (`on_signal`), uma por vez.
struct Instance {
    pipe: OwnedHandle,
    event: OwnedHandle,
    ov: Box<OVERLAPPED>,
    buf: Box<[u8]>,
    carry: Vec<u8>,
    pending: Pending,
    connected: bool,
}

fn h(o: &OwnedHandle) -> HANDLE {
    HANDLE(o.as_raw_handle())
}

impl Instance {
    fn event_handle(&self) -> HANDLE {
        h(&self.event)
    }

    fn create(name: &[u16], first: bool, sa: &SECURITY_ATTRIBUTES) -> Result<Self, String> {
        let mut mode: FILE_FLAGS_AND_ATTRIBUTES = PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED;
        if first {
            mode |= FILE_FLAG_FIRST_PIPE_INSTANCE; // falha se outro servidor já existe
        }
        // SAFETY: atributos válidos durante a chamada.
        let pipe = unsafe {
            CreateNamedPipeW(
                PCWSTR(name.as_ptr()),
                mode,
                PIPE_TYPE_MESSAGE | PIPE_READMODE_MESSAGE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                INSTANCES as u32, // limite fixo: ninguém cria instâncias além das nossas
                BUF as u32,
                BUF as u32,
                0,
                Some(sa),
            )
        };
        if pipe.is_invalid() {
            return Err(format!(
                "CreateNamedPipe: {}",
                windows::core::Error::from_thread()
            ));
        }
        // SAFETY: handle válido recém-criado, com um único dono.
        let pipe = unsafe { own(pipe) };
        // SAFETY: evento manual sem nome.
        let event = unsafe { CreateEventW(None, true, false, None) }
            .map_err(|e| format!("CreateEvent: {e}"))?;
        // SAFETY: handle válido recém-criado, com um único dono.
        let event = unsafe { own(event) };
        let ov = Box::new(OVERLAPPED {
            hEvent: h(&event),
            ..Default::default()
        });
        Ok(Self {
            pipe,
            event,
            ov,
            buf: vec![0u8; BUF].into_boxed_slice(),
            carry: Vec::new(),
            pending: Pending::None,
            connected: false,
        })
    }

    fn fresh_ov(&mut self) {
        *self.ov = OVERLAPPED {
            hEvent: h(&self.event),
            ..Default::default()
        };
    }

    fn signal(&self) {
        // SAFETY: evento válido.
        unsafe {
            let _ = SetEvent(h(&self.event));
        }
    }

    fn start_connect(&mut self) {
        self.connected = false;
        self.carry.clear();
        self.fresh_ov();
        // SAFETY: `ov` (em Box) vive até a conclusão ou o cancelamento.
        match unsafe { ConnectNamedPipe(h(&self.pipe), Some(&raw mut *self.ov)) } {
            Err(e) if e.code() == ERROR_IO_PENDING.to_hresult() => self.pending = Pending::Connect,
            Ok(()) => {
                self.pending = Pending::Connected;
                self.signal();
            }
            Err(e) if e.code() == ERROR_PIPE_CONNECTED.to_hresult() => {
                self.pending = Pending::Connected;
                self.signal();
            }
            Err(e) if e.code() == ERROR_NO_DATA.to_hresult() => {
                // O cliente conectou e fechou antes: desconecta e rearma no próximo ciclo.
                // SAFETY: pipe válido; sem I/O pendente.
                unsafe {
                    let _ = DisconnectNamedPipe(h(&self.pipe));
                }
                self.pending = Pending::Rearm;
                self.signal();
            }
            Err(_) => self.pending = Pending::None, // instância desativada
        }
    }

    fn reconnect(&mut self) {
        // SAFETY: pipe válido; sem I/O pendente aqui.
        unsafe {
            let _ = DisconnectNamedPipe(h(&self.pipe));
        }
        self.start_connect();
    }

    fn start_read(&mut self) {
        self.fresh_ov();
        // SAFETY: `buf` e `ov` (em Box) vivem até a conclusão ou o cancelamento.
        let r = unsafe {
            ReadFile(
                h(&self.pipe),
                Some(&mut self.buf),
                None,
                Some(&raw mut *self.ov),
            )
        };
        match r {
            Ok(()) => self.pending = Pending::Read,
            Err(e)
                if e.code() == ERROR_IO_PENDING.to_hresult()
                    || e.code() == ERROR_MORE_DATA.to_hresult() =>
            {
                self.pending = Pending::Read;
            }
            Err(_) => {
                self.pending = Pending::None;
                self.reconnect();
            }
        }
    }

    /// O evento sinalizou: trata uma conclusão e arma a próxima operação.
    fn on_signal(&mut self, on_record: &mut impl FnMut(u32, u32, Instant)) {
        // SAFETY: evento válido; a próxima operação (ou `signal`) volta a sinalizá-lo.
        unsafe {
            let _ = ResetEvent(h(&self.event));
        }
        let state = std::mem::replace(&mut self.pending, Pending::None);
        let mut n = 0u32;
        match state {
            Pending::None => {}
            Pending::Rearm => self.start_connect(),
            Pending::Connected => {
                self.connected = true;
                self.start_read();
            }
            Pending::Connect => {
                // SAFETY: conexão concluída sobre `ov`.
                let r = unsafe {
                    GetOverlappedResult(h(&self.pipe), &raw const *self.ov, &raw mut n, false)
                };
                if r.is_ok() {
                    self.connected = true;
                    self.start_read();
                } else {
                    self.reconnect();
                }
            }
            Pending::Read => {
                // SAFETY: leitura concluída sobre `ov` (o evento sinalizou).
                let r = unsafe {
                    GetOverlappedResult(h(&self.pipe), &raw const *self.ov, &raw mut n, false)
                };
                let got = (n as usize).min(self.buf.len());
                // One clock read per completion: its records arrived together.
                let now = Instant::now();
                let on_record = |app, us| on_record(app, us, now);
                match r {
                    Ok(()) => {
                        decode_records(&mut self.carry, &self.buf[..got], true, on_record);
                        self.start_read();
                    }
                    Err(e) if e.code() == ERROR_MORE_DATA.to_hresult() => {
                        decode_records(&mut self.carry, &self.buf[..got], false, on_record);
                        self.start_read();
                    }
                    Err(e) if e.code() == ERROR_OPERATION_ABORTED.to_hresult() => {}
                    Err(_) => self.reconnect(),
                }
            }
        }
    }

    /// Cancela o I/O pendente e espera a conclusão (nunca solta `ov`/`buf` com I/O no kernel).
    fn cancel(&mut self) {
        if !matches!(self.pending, Pending::Connect | Pending::Read) {
            return;
        }
        let mut n = 0u32;
        // SAFETY: cancela a operação sobre `ov` e espera a conclusão antes de soltar o Box.
        unsafe {
            let _ = CancelIoEx(h(&self.pipe), Some(&raw const *self.ov));
            let _ = GetOverlappedResult(h(&self.pipe), &raw const *self.ov, &raw mut n, true);
        }
        self.pending = Pending::None;
    }
}

impl Drop for Instance {
    fn drop(&mut self) {
        self.cancel();
    }
}

/// Nome do pipe que o hook do RTSS procura.
const PIPE_NAME: &str = r"\\.\pipe\RTSS_Frametime";

/// Servidor overlapped das 8 instâncias do pipe com justiça round-robin entre clientes.
pub(super) struct PipeServer {
    instances: Vec<Instance>,
    turn: usize,
}

impl PipeServer {
    /// Inicia todas as instâncias do pipe padrão. Todas ou nenhuma: uma vaga livre deixaria
    /// outro processo do usuário criar uma instância e receber conexões do hook (GW inclui
    /// CREATE_PIPE_INSTANCE).
    pub(super) fn start() -> Result<Self, String> {
        Self::start_with_name(PIPE_NAME)
    }

    #[cfg(test)]
    pub(super) fn start_named(name: &str) -> Result<Self, String> {
        Self::start_with_name(name)
    }

    fn start_with_name(name: &str) -> Result<Self, String> {
        let name = wide(name);
        let sid = crate::win::user_sid().ok_or("could not read the user SID")?;
        // DACL protegida: SYSTEM e Administradores com controle total; o usuário (jogo sem
        // elevação) com GRGW, sem WRITE_DAC/WRITE_OWNER. Rótulo de integridade média.
        let sd = crate::win::SecurityDescriptor::from_sddl(&format!(
            "D:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;GRGW;;;{sid})S:(ML;;NW;;;ME)"
        ))
        .map_err(|e| format!("pipe SDDL: {e}"))?;
        let sa = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: sd.raw().0,
            bInheritHandle: false.into(),
        };
        let instances: Result<Vec<Instance>, String> = (0..INSTANCES)
            .map(|i| Instance::create(&name, i == 0, &sa))
            .collect();
        drop(sd);
        let mut instances =
            instances.map_err(|e| format!("frametime pipe (another server running?): {e}"))?;
        for inst in &mut instances {
            inst.start_connect();
        }
        Ok(Self { instances, turn: 0 })
    }

    /// Rearma instâncias inativas e devolve `(total, conectadas)`.
    pub(super) fn rearm_and_status(&mut self) -> (usize, usize) {
        for inst in self
            .instances
            .iter_mut()
            .filter(|i| i.pending == Pending::None)
        {
            inst.start_connect();
        }
        let connected = self.instances.iter().filter(|i| i.connected).count();
        (self.instances.len(), connected)
    }

    /// Atende conclusões de conexão e leitura até `deadline` ou `stop`. Devolve `true` se `stop`
    /// sinalizou.
    pub(super) fn pump(
        &mut self,
        deadline: Instant,
        stop: HANDLE,
        mut on_record: impl FnMut(u32, u32, Instant),
    ) -> bool {
        let mut handled = 0u32;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return false;
            }
            let timeout = left.as_millis().min(u128::from(u32::MAX - 1)) as u32;
            if handled >= MAX_SIGNALS_PER_PUMP {
                // SAFETY: evento válido (dono: o motor, que espera esta thread terminar).
                return unsafe { WaitForSingleObject(stop, timeout) } == WAIT_OBJECT_0;
            }
            // O evento de parada vem primeiro (índice 0); depois os das instâncias armadas,
            // começando por uma diferente a cada volta (justiça entre clientes).
            let mut events = [HANDLE::default(); INSTANCES + 1];
            let mut armed = [0usize; INSTANCES];
            events[0] = stop;
            let mut n = 0;
            for i in 0..self.instances.len() {
                let k = (i + self.turn) % self.instances.len();
                if self.instances[k].pending != Pending::None {
                    armed[n] = k;
                    events[n + 1] = self.instances[k].event_handle();
                    n += 1;
                }
            }
            self.turn = self.turn.wrapping_add(1);
            // SAFETY: eventos válidos (no máximo 9).
            let r = unsafe { WaitForMultipleObjects(&events[..=n], false, timeout) };
            let idx = r.0.wrapping_sub(WAIT_OBJECT_0.0) as usize;
            if idx == 0 {
                return true;
            }
            match armed[..n].get(idx - 1) {
                Some(&k) => {
                    self.instances[k].on_signal(&mut on_record);
                    handled += 1;
                }
                None => return false, // timeout ou erro
            }
        }
    }
}
