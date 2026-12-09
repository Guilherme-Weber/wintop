//! Uso das engines da GPU por processo (aba GPU): PDH `\GPU Engine(*)\Utilization Percentage`.
//!
//! O objeto tem uma instância por processo × engine (centenas a milhares), então a consulta só
//! existe com a aba visível: é aberta ao entrar e fechada ao sair. O contador é de taxa: a 1ª
//! coleta depois de abrir não tem valor (o motor faz o aquecimento).
//!
//! Instância: `pid_<PID>_luid_<LUID>_phys_<N>_eng_<E>_engtype_<tipo>`. Por processo e tipo vale
//! o maior entre as engines do mesmo tipo (como a coluna "GPU engine" do Task Manager).

use std::collections::HashMap;

use crate::model::{Metric, fail, neutral};
use crate::pdh::{PdhError, Query, Slot};
use crate::win::starts_with_ignore_ascii_case;

/// Como `parse`, com o número da engine ("3").
fn parse_engine(name: &str) -> Option<(u32, &str, &str, &str)> {
    let rest = name.strip_prefix("pid_")?;
    let (pid, rest) = rest.split_once('_')?;
    let (adapter, engine) = rest.split_once("_eng_")?;
    let (eng, engtype) = engine.split_once("_engtype_")?;
    Some((pid.parse().ok()?, adapter, eng, engtype))
}

/// Uso do adaptador inteiro (GPU sem NVML), como o Gerenciador de Tarefas: cada engine física
/// soma o uso de todos os processos (teto 100); o uso da GPU é a engine mais ocupada.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct AdapterUse {
    pub usage: f64,
    /// Engines de vídeo: `None` = o adaptador não tem engine desse tipo.
    pub encode: Option<f64>,
    pub decode: Option<f64>,
    /// `true` quando o adaptador expõe engine unificada de vídeo (`*Codec*`, ex.: AMD VCN) sem
    /// engine de encode dedicada (`*Encode*`): `encode` e `decode` representam o mesmo bloco.
    pub unified_video: bool,
    /// Engine mais usada fora 3D e vídeo (tipo, uso); `None` = não existe.
    pub other: Option<(String, f64)>,
    /// Segunda engine mais usada fora 3D e vídeo (tipo diferente de `other`); `None` = não existe.
    pub other_second: Option<(String, f64)>,
}

/// Acumulador em streaming de `AdapterUse`: guarda uma entrada por engine física (~10 por GPU)
/// sem alocar `String` por instância PDH (~540/s).
#[derive(Default)]
struct AdapterUseAcc {
    /// `(phys, eng, engtype, soma)`.
    per: Vec<(String, String, String, f64)>,
}

impl AdapterUseAcc {
    fn new() -> Self {
        Self::default()
    }

    fn push_parsed(&mut self, phys: &str, eng: &str, engtype: &str, v: f64) {
        let v = if v.is_finite() {
            v.clamp(0.0, 100.0)
        } else {
            0.0
        };
        if let Some(entry) = self.per.iter_mut().find(|e| e.0 == phys && e.1 == eng) {
            entry.3 += v;
        } else {
            self.per
                .push((phys.to_string(), eng.to_string(), engtype.to_string(), v));
        }
    }

    fn finish(self) -> AdapterUse {
        let mut out = AdapterUse::default();
        let max = |slot: &mut Option<f64>, v: f64| *slot = Some(slot.unwrap_or(0.0).max(v));
        let mut has_codec = false;
        let mut has_dedicated_encode = false;
        // Maior uso por tipo de engine fora 3D e vídeo (evita repetir duas instâncias do mesmo tipo).
        let mut others: Vec<(String, f64)> = Vec::new();
        for (_, _, engtype, sum) in self.per {
            let v = sum.min(100.0);
            out.usage = out.usage.max(v);
            if engtype.contains("Codec") {
                has_codec = true;
            }
            if engtype.contains("Encode") {
                has_dedicated_encode = true;
            }
            if is_encode(&engtype) {
                max(&mut out.encode, v);
            }
            if is_decode(&engtype) {
                max(&mut out.decode, v);
            }
            if !is_3d(&engtype) && !is_encode(&engtype) && !is_decode(&engtype) {
                if let Some((_, cur)) = others.iter_mut().find(|(t, _)| *t == engtype) {
                    *cur = cur.max(v);
                } else {
                    others.push((engtype, v));
                }
            }
        }
        out.unified_video = has_codec && !has_dedicated_encode;
        // Em vídeo unificado (AMD VCN), o valor de codec agrega também `Video Decode 1` se maior.
        if out.unified_video
            && let Some(dec) = out.decode
        {
            max(&mut out.encode, dec);
            max(&mut out.decode, out.encode.unwrap_or(dec));
        }
        others.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        let mut it = others.into_iter();
        out.other = it.next();
        out.other_second = it.next();
        out
    }
}

/// Agrega o uso do adaptador (thread rápida) para vários prefixos de LUID numa única passagem.
pub(super) fn aggregate_adapter_use(
    prefixes: &[Option<&str>],
    rows: impl FnOnce(&mut dyn FnMut(&str, f64)) -> Result<(), PdhError>,
) -> Result<Vec<AdapterUse>, PdhError> {
    let mut accs: Vec<AdapterUseAcc> = (0..prefixes.len()).map(|_| AdapterUseAcc::new()).collect();
    rows(&mut |name, v| {
        let Some((_, adapter, eng, engtype)) = parse_engine(name) else {
            return;
        };
        for (acc, pref) in accs.iter_mut().zip(prefixes) {
            if let Some(p) = pref
                && starts_with_ignore_ascii_case(adapter, p)
            {
                acc.push_parsed(&adapter[p.len()..], eng, engtype, v);
            }
        }
    })?;
    Ok(accs.into_iter().map(AdapterUseAcc::finish).collect())
}

/// Engine 3D (AMD expõe também "High Priority 3D" para o compositor/DWM).
pub fn is_3d(engtype: &str) -> bool {
    engtype == "3D" || engtype.ends_with(" 3D")
}

/// Engine de codificação de vídeo. A AMD expõe encode e decode numa engine só
/// ("VideoCodec"): vale para os dois.
pub fn is_encode(engtype: &str) -> bool {
    engtype.contains("Encode") || engtype.contains("Codec")
}

/// Engine de decodificação de vídeo (ver `is_encode`).
pub fn is_decode(engtype: &str) -> bool {
    engtype.contains("Decode") || engtype.contains("Codec")
}

/// PID → (tipo de engine → uso %), só das instâncias do adaptador `luid`.
pub(super) type Engines = HashMap<u32, Vec<(String, f64)>>;

/// Acumulador em streaming de `Engines` (aba GPU): evita materializar `Vec<(String, f64)>`.
#[derive(Default)]
struct EnginesAcc {
    by_pid: Engines,
}

impl EnginesAcc {
    fn new() -> Self {
        Self::default()
    }

    fn push_parsed(&mut self, pid: u32, engtype: &str, v: f64) {
        let v = if v.is_finite() {
            v.clamp(0.0, 100.0)
        } else {
            0.0
        };
        let list = self.by_pid.entry(pid).or_default();
        if let Some((_, cur)) = list.iter_mut().find(|(t, _)| t == engtype) {
            *cur = cur.max(v);
        } else {
            list.push((engtype.to_string(), v));
        }
    }

    fn finish(mut self) -> Engines {
        for v in self.by_pid.values_mut() {
            v.sort_by(|a, b| a.0.cmp(&b.0));
        }
        self.by_pid
    }
}

/// Agrega uso por PID e tipo de engine para cada adaptador da lista numa única passagem.
pub(super) fn aggregate_per_gpu(
    prefixes: &[Option<&str>],
    rows: impl FnOnce(&mut dyn FnMut(&str, f64)) -> Result<(), PdhError>,
) -> Result<Vec<Engines>, PdhError> {
    let mut accs: Vec<EnginesAcc> = (0..prefixes.len()).map(|_| EnginesAcc::new()).collect();
    rows(&mut |name, v| {
        let Some((pid, adapter, _, engtype)) = parse_engine(name) else {
            return;
        };
        for (acc, pref) in accs.iter_mut().zip(prefixes) {
            if let Some(p) = pref
                && starts_with_ignore_ascii_case(adapter, p)
            {
                acc.push_parsed(pid, engtype, v);
            }
        }
    })?;
    Ok(accs.into_iter().map(EnginesAcc::finish).collect())
}

/// Consulta aberta só enquanto a aba GPU está visível (com tolerância de 2 ciclos fora de vista
/// antes de fechar, evitando reaquecimento ao alternar rapidamente).
pub(super) struct EngineCollector {
    open: Option<(Query, Slot)>,
    /// Coletas desde a abertura (taxa só existe a partir da 2ª).
    samples: u32,
    /// Ciclos seguidos com a aba GPU fora de vista.
    hidden: u32,
}

impl EngineCollector {
    pub(super) fn new() -> Self {
        Self {
            open: None,
            samples: 0,
            hidden: 0,
        }
    }

    fn close(&mut self) {
        self.open = None;
        self.samples = 0;
        self.hidden = 0;
    }

    fn prepare_with(
        &mut self,
        visible: bool,
        is_open: bool,
        mut close: impl FnMut(&mut Self),
        mut warmup: impl FnMut(&mut Self) -> bool,
    ) -> bool {
        if visible {
            self.hidden = 0;
            if self.samples == 0 {
                return warmup(self);
            }
            return false;
        }
        if is_open {
            self.hidden += 1;
            if self.hidden >= 2 {
                close(self);
            }
        }
        false
    }

    /// Prepara o ciclo conforme a visibilidade da aba GPU: abre e aquece se entrou em vista;
    /// fecha após 2 ciclos ocultos. Devolve `true` somente quando um aquecimento rodou e teve êxito.
    pub(super) fn prepare(&mut self, visible: bool) -> bool {
        let is_open = self.open.is_some();
        self.prepare_with(visible, is_open, Self::close, |this| this.collect().is_ok())
    }

    /// Coleta (abrindo a consulta se preciso). Devolve se já há taxa (2ª coleta em diante).
    fn collect(&mut self) -> Result<bool, String> {
        let (q, slot) = self.open.get_or_insert_with(|| {
            let q = Query::open();
            let slot = q.add(r"\GPU Engine(*)\Utilization Percentage");
            (q, slot)
        });
        // Contador recusado: a causa real (ex.: objeto PDH ausente), não "sem dados".
        slot.as_ref().map_err(ToString::to_string)?;
        q.collect().map_err(String::from)?;
        self.samples = self.samples.saturating_add(1);
        Ok(self.samples >= 2)
    }

    /// Coleta e agrega o uso das engines por processo para cada adaptador.
    pub(super) fn read_per_gpu(&mut self, prefixes: &[Option<&str>]) -> Metric<Vec<Engines>> {
        match self.collect() {
            Ok(true) => {
                let Some((q, slot)) = &self.open else {
                    return fail("GPU engine query is closed");
                };
                aggregate_per_gpu(prefixes, |emit| q.for_each_array(slot, emit))
                    .map_err(|e| crate::model::Missing::Fail(e.into()))
            }
            // 1ª coleta depois de abrir: a taxa ainda não existe (não é "0%").
            Ok(false) => neutral("waiting for a second sample"),
            Err(e) => fail(e),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn adapter_use(rows: &[(&str, f64)], luid: &str) -> AdapterUse {
        aggregate_adapter_use(&[Some(luid)], |emit| {
            for &(n, v) in rows {
                emit(n, v);
            }
            Ok(())
        })
        .expect("ok")
        .pop()
        .expect("um adaptador")
    }

    fn group(rows: &[(&str, f64)], luid: &str) -> Engines {
        aggregate_per_gpu(&[Some(luid)], |emit| {
            for &(n, v) in rows {
                emit(n, v);
            }
            Ok(())
        })
        .expect("ok")
        .pop()
        .expect("um adaptador")
    }

    /// Nomes de instância e valores quaisquer do PDH (NaN, infinitos, negativos): uso sempre
    /// em 0..=100.
    #[test]
    fn fuzz_instancias_do_pdh() {
        let seed = "pid_1234_luid_0x00000000_0x0000d1e1_phys_0_eng_3_engtype_VideoDecode";
        let other = "pid_1234_luid_0x00000000_0x0000d1e1_phys_0_eng_0_engtype_3D";
        crate::fuzz::run_text("gpu_engine", &[seed, other], 256, |name| {
            // Um valor por chamada: um 100 de outro valor não esconde um NaN que passou.
            let edges = [
                f64::NAN,
                f64::INFINITY,
                f64::NEG_INFINITY,
                -5.0,
                50.0,
                1e300,
            ];
            for v in edges {
                let rows = [(name, v), (other, v)];
                for luid in ["luid_0x00000000_0x0000d1e1", ""] {
                    let u = adapter_use(&rows, luid);
                    for x in [Some(u.usage), u.encode, u.decode, u.other.map(|o| o.1)]
                        .into_iter()
                        .flatten()
                    {
                        assert!((0.0..=100.0).contains(&x));
                    }
                    for engines in group(&rows, luid).values() {
                        assert!(engines.iter().all(|(_, v)| (0.0..=100.0).contains(v)));
                        assert!(engines.windows(2).all(|w| w[0].0 < w[1].0));
                    }
                }
            }
        });
    }

    /// Uso do adaptador: soma por engine física entre os processos, máximo entre as engines.
    #[test]
    fn uso_do_adaptador() {
        let l = "luid_0x00000000_0x0000d1e1_phys_";
        let row = |pid: u32, luid: &str, eng: u32, t: &str, v: f64| {
            (
                format!("pid_{pid}_luid_0x00000000_0x0000{luid}_phys_0_eng_{eng}_engtype_{t}"),
                v,
            )
        };
        let owned = [
            row(10, "D1E1", 0, "3D", 30.0),
            row(11, "D1E1", 0, "3D", 25.0),
            row(10, "D1E1", 1, "Copy", 70.0),
            row(12, "D1E1", 4, "VideoDecode", 80.0),
            row(12, "D1E1", 4, "VideoDecode", 50.0),
            row(13, "AAAA", 0, "3D", 99.0),
            row(14, "D1E1", 2, "3D", f64::NAN),
        ];
        let rows: Vec<(&str, f64)> = owned.iter().map(|(s, v)| (s.as_str(), *v)).collect();
        let u = adapter_use(&rows, l);
        assert_eq!(u.usage, 100.0); // 80 + 50 na mesma engine de decode, teto 100
        assert_eq!(u.decode, Some(100.0));
        assert_eq!(u.encode, None);
        let only3d = adapter_use(&rows[..3], l);
        assert_eq!(only3d.usage, 70.0);
        let codec = row(1, "D1E1", 5, "VideoCodec", 12.0);
        let codec_u = adapter_use(&[(codec.0.as_str(), codec.1)], l);
        assert_eq!((codec_u.encode, codec_u.decode), (Some(12.0), Some(12.0)));
        assert!(codec_u.unified_video);
        assert!(!u.unified_video);
        assert_eq!(adapter_use(&rows, "luid_0x1_"), AdapterUse::default());
        // Fora o 3D e o vídeo: a Copy (a engine 3D do outro adaptador não entra).
        assert_eq!(u.other, Some(("Copy".into(), 70.0)));
        assert_eq!(u.other_second, None);
        assert_eq!(adapter_use(&rows[..2], l).other, None);
        // AMD expõe "High Priority 3D" (DWM): entra no uso 3D, não polui "other".
        let hp3d = row(1, "D1E1", 9, "High Priority 3D", 44.0);
        let hp3d_u = adapter_use(&[(hp3d.0.as_str(), hp3d.1)], l);
        assert_eq!(hp3d_u.usage, 44.0);
        assert_eq!(hp3d_u.other, None);
        // Empate: o tipo de nome menor (resultado estável entre coletas), e o 2º vai para other_second.
        let tie_a = row(1, "D1E1", 6, "Compute_0", 5.0);
        let tie_b = row(1, "D1E1", 1, "Copy", 5.0);
        let tie = adapter_use(
            &[(tie_a.0.as_str(), tie_a.1), (tie_b.0.as_str(), tie_b.1)],
            l,
        );
        assert_eq!(tie.other, Some(("Compute_0".into(), 5.0)));
        assert_eq!(tie.other_second, Some(("Copy".into(), 5.0)));

        // Roteamento para múltiplos adaptadores (incluindo um sem prefixo PDH).
        let multi = aggregate_adapter_use(
            &[Some(l), None, Some("luid_0x00000000_0x0000AAAA_phys_")],
            |emit| {
                for &(n, v) in &rows {
                    emit(n, v);
                }
                Ok(())
            },
        )
        .expect("multi");
        assert_eq!(multi[0].usage, 100.0);
        assert_eq!(multi[1], AdapterUse::default());
        assert_eq!(multi[2].usage, 99.0);
    }

    #[test]
    fn instancia_de_engine() {
        assert_eq!(
            parse_engine("pid_1234_luid_0x00000000_0x0000D1E1_phys_0_eng_3_engtype_VideoDecode"),
            Some((
                1234,
                "luid_0x00000000_0x0000D1E1_phys_0",
                "3",
                "VideoDecode"
            ))
        );
        assert_eq!(parse_engine("luid_0x0_phys_0_eng_0_engtype_3D"), None);
        assert_eq!(parse_engine("pid_x_luid_0_eng_0_engtype_3D"), None);
    }

    #[test]
    fn maior_por_tipo_e_filtro_do_adaptador() {
        let l = "luid_0x00000000_0x0000d1e1_phys_";
        let rows = [
            (
                "pid_10_luid_0x00000000_0x0000D1E1_phys_0_eng_0_engtype_3D",
                40.0,
            ),
            (
                "pid_10_luid_0x00000000_0x0000D1E1_phys_0_eng_1_engtype_Copy",
                3.0,
            ),
            (
                "pid_10_luid_0x00000000_0x0000D1E1_phys_0_eng_2_engtype_Copy",
                9.0,
            ),
            (
                "pid_10_luid_0x00000000_0x0000AAAA_phys_0_eng_0_engtype_3D",
                99.0,
            ),
            (
                "pid_11_luid_0x00000000_0x0000D1E1_phys_0_eng_0_engtype_3D",
                150.0,
            ),
        ];
        let g = group(&rows, l);
        assert_eq!(
            g[&10],
            vec![("3D".to_string(), 40.0), ("Copy".to_string(), 9.0)]
        );
        assert_eq!(g[&11], vec![("3D".to_string(), 100.0)]);
        let multi = aggregate_per_gpu(
            &[Some(l), Some("luid_0x00000000_0x0000AAAA_phys_")],
            |emit| {
                for &(n, v) in &rows {
                    emit(n, v);
                }
                Ok(())
            },
        )
        .expect("multi");
        assert_eq!(multi[1][&10], vec![("3D".to_string(), 99.0)]);
    }

    #[test]
    fn ciclo_de_vida_e_tolerancia_ao_ocultar() {
        let mut c = EngineCollector::new();
        let open = std::cell::Cell::new(false);
        let warm = |this: &mut EngineCollector, ok: bool| {
            this.prepare_with(
                true,
                open.get(),
                |t| {
                    open.set(false);
                    t.close();
                },
                |t| {
                    if ok {
                        open.set(true);
                        t.samples = 1;
                    }
                    ok
                },
            )
        };
        // Se o aquecimento falhar, não dorme nem marca como aberto.
        assert!(!warm(&mut c, false));
        assert!(!open.get() && c.samples == 0);
        // Sucesso no aquecimento -> retorna true e abre.
        assert!(warm(&mut c, true));
        assert!(open.get() && c.samples == 1);
        // Já aquecido -> não repete aquecimento.
        assert!(!warm(&mut c, true));
        // 1º ciclo oculto mantém aberto; voltar à aba não reaquece.
        assert!(!c.prepare_with(false, open.get(), |_| unreachable!(), |_| unreachable!()));
        assert!(open.get() && c.hidden == 1);
        assert!(!warm(&mut c, true));
        assert_eq!(c.hidden, 0);
        // 2 ciclos ocultos seguidos fecham a consulta.
        assert!(!c.prepare_with(false, open.get(), |_| unreachable!(), |_| unreachable!()));
        assert!(open.get() && c.hidden == 1);
        assert!(!c.prepare_with(
            false,
            open.get(),
            |t| {
                open.set(false);
                t.close();
            },
            |_| unreachable!()
        ));
        assert!(!open.get() && c.samples == 0 && c.hidden == 0);
    }

    /// Abre a consulta real: a 1ª coleta não tem taxa; a 2ª tem linhas de algum processo.
    #[test]
    #[ignore = "hardware: GPU com WDDM; varia com o que está aberto"]
    fn consulta_real() {
        let mut c = EngineCollector::new();
        assert_eq!(c.collect(), Ok(false));
        std::thread::sleep(std::time::Duration::from_millis(300));
        let t = std::time::Instant::now();
        assert_eq!(c.collect(), Ok(true));
        let (q, slot) = c.open.as_ref().expect("aberta");
        let rows = q.array(slot).expect("linhas");
        println!("{} instâncias em {:?}", rows.len(), t.elapsed());
        assert!(!rows.is_empty());
    }
}
