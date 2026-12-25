//! Testes da interface: snapshots do `insta` sobre um terminal de teste, com dados fixos
//! parecidos com os da máquina de desenvolvimento.

use std::sync::Arc;
use std::time::Duration;

use ratatui::Terminal;
use ratatui::backend::TestBackend;

use super::view::{self, Column, State};
use crate::model::{
    Battery, Bus, CompressedMemory, Counts, Cpu, CpuSensors, Disk, DiskTemp, Fan, Fast, Fps, Game,
    Gpu, GpuSlow, Memory, MemoryHardware, Missing, Nic, OwnUsage, Slow, Topology, WifiInfo, fail,
    neutral,
};

const GB: u64 = 1 << 30;
const MB: u64 = 1 << 20;

fn cpu() -> Cpu {
    Cpu {
        name: Ok("AMD Ryzen 7 5700X3D 8-Core Processor".into()),
        topology: Ok(Topology {
            sockets: 1,
            cores: 8,
            logical: 16,
            l1: 512 << 10,
            l2: 4 * MB,
            l3: 96 * MB,
        }),
        base_mhz: Ok(3001),
        virtualization: Ok(true),
        usage: Ok(23.6),
        per_logical: Ok((0..16).map(|i| f64::from(i * 6 % 100)).collect()),
        kernel_per_logical: Ok((0..16).map(|i| f64::from(i * 2 % 30)).collect()),
        kernel: Ok(5.6),
        freq_mhz: Ok(3812.0),
        freq_per_logical: Ok((0..16).map(|i| 3600.0 + f64::from(i) * 60.0).collect()),
        counts: Ok(Counts {
            processes: 362,
            threads: 7651,
            handles: 182_004,
        }),
        uptime: Duration::from_secs(5 * 3600 + 8 * 60),
    }
}

fn disk(n: u32, model: &str, letters: &[&str], bus: Bus, ssd: bool, member: bool) -> Disk {
    Disk {
        number: n,
        model: Ok(model.into()),
        bus: Ok(bus),
        ssd: Ok(ssd),
        capacity: Ok(477 * GB),
        pool_member: Ok(member),
        letters: letters.iter().map(ToString::to_string).collect(),
        // O disco 8 (F:) com menos de 10% livre (laranja); sem letra, estado neutro.
        free: if letters.is_empty() {
            crate::model::neutral("no volume")
        } else if n == 8 {
            Ok((30 * GB, 477 * GB))
        } else {
            Ok((210 * GB, 477 * GB))
        },
        system: letters.contains(&"C:"),
        pagefile: letters.contains(&"C:"),
        active: Ok(f64::from(n) * 3.0),
        read: Ok(f64::from(n) * 1_000_000.0),
        write: Ok(512_000.0),
        response: Ok(0.0004),
        iops: Ok(f64::from(n) * 40.0),
        queue: Ok(n % 3),
    }
}

fn gpu() -> Gpu {
    let clock = |c| Ok((c, 3090));
    Gpu {
        index: 0,
        no_nvml: None,
        power_is_apu: false,
        name: Ok("NVIDIA GeForce RTX 5070 Ti".into()),
        driver: Ok("621.01".into()),
        vbios: Ok("98.03.58.00.96".into()),
        usage: Ok(65),
        mem_activity: Ok(8),
        dedicated: Ok((11 * GB, 16_303 * MB)),
        shared: Ok((3 * GB, 16 * GB)),
        physical: Ok([11 * GB, 4 * GB, 308 * MB, 16_303 * MB]),
        temp: Ok(45),
        temp_slowdown: Ok(90),
        temp_margin: Ok(43),
        clock_graphics: clock(2767),
        clock_sm: clock(2767),
        clock_mem: Ok((14_001, 14_001)),
        clock_video: clock(2220),
        power: Ok((65.6, 300.0)),
        fans: Ok(vec![
            Fan {
                percent: Ok(34),
                rpm: Ok(1170),
            },
            Fan {
                percent: Ok(0),
                rpm: neutral("stopped"),
            },
        ]),
        pcie_link: Ok((4, 16)),
        encoder: Ok(73),
        unified_video: false,
        other_engine: Ok(("Copy".into(), 12)),
        other_engine_2: neutral("no other engine reported"),
        decoder: Ok(10),
        pstate: Ok(0),
        throttle: Ok(vec![]),
    }
}

pub(crate) fn fast(step: u32) -> Fast {
    let mut c = cpu();
    c.usage = Ok(f64::from(step * 7 % 100));
    let mut g = gpu();
    g.usage = Ok(step * 11 % 100);
    Fast {
        cpu: Ok(c),
        cpu_sensors: Ok(CpuSensors::amd(
            Ok(61.0),
            Ok(vec![("CCD1".into(), 58.25)]),
            Ok(57.5),
        )),
        memory: Ok(Memory {
            total: Ok(32 * GB),
            used: Ok(21 * GB),
            commit: Ok((40 * GB, 48 * GB)),
            commit_peak: Ok(48 * GB),
            compressed: Ok(CompressedMemory {
                compressed: 1843 * MB,
                uncompressed: 5530 * MB,
            }),
            cached: Ok(7 * GB),
            standby: Ok(6 * GB),
            modified: Ok(GB),
            paged_pool: Ok(GB),
            nonpaged_pool: Ok(889 * MB),
            pagefile_usage: Ok((131 * MB, 16 * GB)),
            paging: Ok((0.0, 0.0)),
            hardware: Ok(MemoryHardware {
                kind: "DDR4",
                speed_mt: Some(3600),
                slots_used: 4,
                slots_total: 4,
                form_factor: Some("DIMM"),
            }),
            hardware_reserved: Ok(88 * MB),
            bad_pages: Ok(0),
        }),
        disks: Ok(vec![
            disk(0, "Netac SSD 512GB", &["E:"], Bus::Sata, true, false),
            disk(1, "HGST HCC545050A7E380", &[], Bus::Sata, false, true),
            disk(7, "NE-512 Por", &["C:"], Bus::Nvme, true, false),
            disk(
                8,
                "Microsoft Storage Space Device",
                &["F:"],
                Bus::Spaces,
                false,
                false,
            ),
        ]),
        nics: Ok(vec![
            Nic {
                alias: "Ethernet".into(),
                description: "Realtek Gaming GbE Family Controller".into(),
                link: neutral("disconnected"),
                send: Ok(0.0),
                recv: Ok(0.0),
                errors: Ok((0, 0)),
                wifi: None,
            },
            Nic {
                alias: "X540-AT2 NET".into(),
                description: "Intel(R) Ethernet Controller X540-AT2".into(),
                link: Ok(1_000_000_000),
                send: Ok(f64::from(step) * 1000.0),
                recv: Ok(f64::from(step) * 50_000.0),
                errors: Ok((0, 0)),
                wifi: None,
            },
        ]),
        gpus: Ok(vec![g]),
        battery: Ok(None),
        own: Ok(OwnUsage {
            cpu: Ok(0.015),
            private_ws: Ok(25 * MB),
            commit: Ok(33 * MB),
        }),
        took: Duration::from_micros(1800),
    }
}

pub(crate) fn slow() -> Slow {
    let model = |n| match n {
        0 => "Netac SSD 512GB",
        1 => "HGST HCC545050A7E380",
        7 => "NE-512 Por",
        _ => "Microsoft Storage Space Device",
    };
    let t = |n, c, s| DiskTemp {
        number: n,
        model: Some(model(n).to_string()),
        celsius: c,
        source: s,
        health: Ok(false),
        space: (n == 1).then_some(Ok(8)),
    };
    Slow {
        gpus: Ok(vec![GpuSlow {
            index: 0,
            pcie_tx: Ok(55 * MB),
            pcie_rx: Ok(250 * MB),
            vram: Ok(crate::model::VramBreakdown {
                total: 16_303 * MB,
                used: 11 * GB,
                segments: vec![
                    (crate::model::VramKind::App, 2 * GB),
                    (crate::model::VramKind::Compositor, 859 * MB),
                    (crate::model::VramKind::Browser, 638 * MB),
                    (crate::model::VramKind::System, 105 * MB),
                    (crate::model::VramKind::Kernel, 4 * MB),
                    (crate::model::VramKind::Free, 5 * GB),
                ],
                processes: vec![],
            }),
            shared: Ok(crate::model::VramBreakdown {
                total: 16 * GB,
                used: 3 * GB,
                segments: vec![
                    (crate::model::VramKind::App, 1500 * MB),
                    (crate::model::VramKind::Compositor, 400 * MB),
                    (crate::model::VramKind::Browser, 900 * MB),
                    (crate::model::VramKind::System, 200 * MB),
                    (crate::model::VramKind::Kernel, 72 * MB),
                    (crate::model::VramKind::Free, 13 * GB),
                ],
                processes: vec![],
            }),
            procs: None,
        }]),
        disk_temps: Ok(vec![
            t(0, Ok(39), "SMART 194"),
            t(1, neutral("asleep"), ""),
            t(7, Ok(47), "native"),
            t(8, Ok(40), "pool members"),
        ]),
        procs: None,
        game_ram: Some((4242, 6 * GB)),
        proc_conns: None,
        proc_net: None,
        took: Duration::from_millis(60),
    }
}

pub(super) fn game() -> Fps {
    Fps {
        rtss: Ok("shared memory 2.21".into()),
        pipe: Ok((8, 1)),
        etw: Ok("DXGI + Reflex markers"),
        game: Ok(Game {
            pid: 4242,
            name: "deadlock.exe".into(),
            api: "D3D11",
            resolution: Ok((2560, 1440)),
            source: crate::model::FrameSource::Pipe,
            fps: Ok(143.6),
            framegen: None,
            frametime: Ok((6.96, 5.1, 11.4)),
            lows: Ok((98.0, 61.0)),
            gpu_time: Ok((5.2, 6.8)),
            cpu_time: None,
            render_latency_ms: None,
            bound: Ok("GPU"),
            peak_ms: Some(11.4),
        }),
        hooked: vec![4242],
    }
}

fn render(st: &mut State, w: u16, h: u16) -> String {
    let mut t = Terminal::new(TestBackend::new(w, h)).expect("terminal de teste");
    t.draw(|f| view::draw(f, st)).expect("desenho");
    t.backend().to_string()
}

fn filled() -> State {
    let mut st = State::new(1000);
    for i in 0..120 {
        st.push_fast(fast(i));
        st.push_fps(game());
    }
    st.slow = Some(slow().into());
    st
}

/// Coluna "free" dos discos: laranja (`disk_low`) abaixo de 10% livre, cor de rótulo acima.
#[test]
fn espaco_livre_laranja_abaixo_de_10_por_cento() {
    let mut st = filled();
    let mut t = Terminal::new(TestBackend::new(160, 48)).expect("terminal de teste");
    t.draw(|f| view::draw(f, &mut st)).expect("desenho");
    let buf = t.backend().buffer().clone();
    let find = |text: &str| -> (u16, u16) {
        for y in 0..buf.area.height {
            let row: String = (0..buf.area.width)
                .map(|x| buf[(x, y)].symbol().to_string())
                .collect();
            if let Some(i) = row.find(text) {
                let x = row[..i].chars().count() as u16;
                return (x, y);
            }
        }
        panic!("{text} não encontrado");
    };
    let th = super::theme::th();
    let (x, y) = find(" 30.0 GB ");
    assert_eq!(buf[(x + 1, y)].fg, th.disk_low);
    let (x, y) = find(" 210 GB ");
    assert_eq!(buf[(x + 1, y)].fg, th.label);
}

/// Em 80 colunas só cabe uma coluna: o livre abaixo de 10% substitui a capacidade (o alerta
/// laranja não some no terminal pequeno).
#[test]
fn espaco_livre_baixo_aparece_em_80_colunas() {
    // C: (o disco que cabe na aba Geral em 80x24) com 30 GB livres de 477 GB.
    let mut st = State::new(1000);
    for i in 0..120 {
        let mut f = fast(i);
        if let Ok(list) = &mut f.disks {
            for d in list.iter_mut().filter(|d| d.number == 7) {
                d.free = Ok((30 * GB, 477 * GB));
            }
        }
        st.push_fast(f);
        st.push_fps(game());
    }
    st.slow = Some(slow().into());
    let mut t = Terminal::new(TestBackend::new(80, 24)).expect("terminal de teste");
    t.draw(|f| view::draw(f, &mut st)).expect("desenho");
    let buf = t.backend().buffer().clone();
    let th = super::theme::th();
    let mut achou = false;
    for y in 0..buf.area.height {
        let row: String = (0..buf.area.width)
            .map(|x| buf[(x, y)].symbol().to_string())
            .collect();
        if let Some(i) = row.find("30.0 GB") {
            let x = row[..i].chars().count() as u16;
            assert_eq!(buf[(x, y)].fg, th.disk_low);
            achou = true;
        }
    }
    assert!(achou, "livre baixo não apareceu em 80x24");
}

/// `graph_symbols = "block"` (terminals without braille): the Overview draws its graphs and bars
/// only with WGL4 blocks.
#[test]
fn overview_block_mode_120x30() {
    super::glyphs::set(super::glyphs::Glyphs::Eighths);
    let mut st = filled();
    st.clock = "10:33:28".into();
    let out = render(&mut st, 120, 30);
    super::glyphs::set(super::glyphs::Glyphs::Braille);
    assert!(
        !out.chars().any(|c| ('\u{2800}'..='\u{28FF}').contains(&c)),
        "braille in block mode"
    );
    insta::assert_snapshot!(out);
}

#[test]
fn geral_com_jogo() {
    insta::assert_snapshot!(render(&mut filled(), 160, 48));
}

/// Without the RTSS GPU time (Vulkan games) the CPU/GPU verdict is neutral: the line reads
/// "limited by n/a (cause)", not "limited by <cause>" as if the cause were the verdict.
#[test]
fn game_bound_without_gpu_time_reads_n_a() {
    let mut st = State::new(1000);
    for i in 0..120 {
        st.push_fast(fast(i));
        let mut f = game();
        if let Ok(g) = &mut f.game {
            let none = crate::model::Missing::Neutral("not available in this game".into());
            g.gpu_time = Err(none.clone());
            g.bound = Err(none);
        }
        st.push_fps(f);
    }
    st.slow = Some(slow().into());
    let out = render(&mut st, 160, 48);
    assert!(
        out.contains("limited by n/a (not available in this game)"),
        "{out}"
    );
    let pt = pt_br(st, 160, 48);
    assert!(pt.contains("n/d ("), "{pt}");
}

/// The net graph scale sits at the right end of the rate line (the graph keeps every row
/// below), on the wrapped second rate line when the box is narrow.
#[test]
fn net_scale_on_the_rate_line() {
    for (w, h) in [(120, 30), (240, 67)] {
        let out = render(&mut filled(), w, h);
        let rate = out
            .lines()
            .find(|l| l.contains("scale "))
            .unwrap_or_else(|| panic!("no scale at {w}x{h}:\n{out}"));
        assert!(
            rate.contains("max "),
            "scale not on the rate line at {w}x{h}: {rate}"
        );
    }
}

#[test]
fn geral_conhost_120x30() {
    // Tamanho padrão do console clássico, onde o atalho sem UAC abre o wintop.
    let mut st = filled();
    st.clock = "10:33:28".into();
    insta::assert_snapshot!(render(&mut st, 120, 30));
}

#[test]
fn geral_1080p() {
    // Tamanho da janela do usuário: Windows Terminal maximizado num monitor 1080p.
    let mut st = filled();
    st.clock = "10:33:28".into();
    insta::assert_snapshot!(render(&mut st, 210, 52));
}

#[test]
fn geral_terminal_pequeno() {
    // Não pode entrar em pânico nem sair dos limites num terminal apertado.
    insta::assert_snapshot!(render(&mut filled(), 80, 24));
}

#[test]
fn antes_da_primeira_coleta() {
    insta::assert_snapshot!(render(&mut State::new(1000), 100, 30));
}

#[test]
fn falhas_e_estados_neutros() {
    let mut st = State::new(500);
    let mut f = fast(3);
    f.cpu_sensors = neutral("CPU not supported (not AMD)");
    f.gpus = fail("NVML (C:\\Windows\\System32\\nvml.dll): library not found");
    st.push_fast(f);
    st.push_fps(Fps {
        rtss: Err(Missing::Fail("RTSS not running".into())),
        pipe: Ok((8, 0)),
        etw: Ok("DXGI + Reflex markers"),
        game: Err(Missing::Fail("RTSS not running".into())),
        hooked: vec![],
    });
    insta::assert_snapshot!(render(&mut st, 140, 40));
}

/// As bordas de cada caixa ficam intactas: nada desenhado por cima delas.
fn bordas_intactas(st: &mut State, w: u16, h: u16) {
    let mut t = Terminal::new(TestBackend::new(w, h)).expect("terminal de teste");
    t.draw(|f| view::draw(f, st)).expect("desenho");
    let buf = t.backend().buffer();
    let at = |x: u16, y: u16| buf[(x, y)].symbol().to_string();
    let screen = || {
        (0..h)
            .map(|y| (0..w).map(|x| at(x, y)).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n")
    };
    for y in 0..h {
        for x in 0..w {
            let s = at(x, y);
            assert!(!s.chars().any(char::is_control), "({x},{y}) {s:?}");
            // Laterais intactas: abaixo de cada canto de cima, só `│`, junções `├`/`┤` de
            // divisores internos, ou `┃` (barra de rolagem na borda direita) até o canto de baixo.
            let (bottom, allow_junction, allow_thumb) = match s.as_str() {
                "╭" => ("╰", "├", false),
                "╮" => ("╯", "┤", true),
                _ => continue,
            };
            let mut yy = y + 1;
            while yy < h
                && (at(x, yy) == "│"
                    || at(x, yy) == allow_junction
                    || (allow_thumb && at(x, yy) == "┃"))
            {
                yy += 1;
            }
            assert!(
                yy < h && at(x, yy) == bottom,
                "borda quebrada abaixo de ({x},{y}) em {w}x{h}: {:?}\n{}",
                if yy < h { at(x, yy) } else { "fim".into() },
                screen()
            );
        }
    }
}

#[test]
fn larguras_estreitas_sem_vazamento() {
    let mut st = filled();
    // Abaixo do piso da aba Geral: o aviso honesto, com o tamanho pedido e o atual.
    let out = render(&mut st, 60, 24);
    assert!(out.contains("terminal too small") && out.contains("80x24") && out.contains("60x24"));
    // No piso, a borda direita da caixa da CPU continua sendo borda em toda a altura (a linha
    // 0 é a barra de abas; a caixa começa na 1).
    let mut t = Terminal::new(TestBackend::new(80, 24)).expect("terminal de teste");
    t.draw(|f| view::draw(f, &mut st)).expect("desenho");
    let buf = t.backend().buffer();
    let top = 1u16;
    let cpu_right = (0..80u16)
        .find(|&x| buf[(x, top)].symbol() == "╮")
        .expect("canto da caixa da CPU");
    let bottom = (top + 1..24u16)
        .find(|&y| buf[(cpu_right, y)].symbol() == "╯")
        .expect("canto inferior da caixa da CPU");
    for y in top + 1..bottom {
        assert!(
            matches!(buf[(cpu_right, y)].symbol(), "│" | "┤"),
            "linha {y}: {:?}",
            buf[(cpu_right, y)].symbol()
        );
    }
    bordas_intactas(&mut st, 80, 24);
}

#[test]
fn terminal_minusculo_nao_quebra() {
    let mut st = filled();
    // Inclui larguras em que a grade de lógicos, as barras e a rede não cabem (achado da
    // revisão: escrita fora do buffer e por cima das caixas vizinhas).
    for (w, h) in [
        (3, 0),
        (1, 1),
        (10, 3),
        (100, 30),
        (120, 40),
        (140, 40),
        (30, 8),
        (200, 5),
        (30, 20),
        (40, 20),
        (45, 30),
        (60, 24),
        (68, 30),
        (79, 40),
        (300, 100),
    ] {
        let _ = render(&mut st, w, h);
    }
}

#[test]
fn falha_de_rede_nao_vira_desconectada() {
    let mut st = State::new(1000);
    let mut f = fast(5);
    if let Ok(list) = &mut f.nics {
        list[1].link = fail("link speed unknown");
    }
    st.push_fast(f);
    let out = render(&mut st, 160, 48);
    assert!(out.contains("! link speed unknown"), "{out}");
    assert!(!out.contains("disconnected: Ethernet, X540"), "{out}");
}

#[test]
fn temperatura_de_outro_disco_nao_aparece() {
    let mut st = filled();
    // Outro disco ocupou o número 7 (hot-plug): a temperatura lida do modelo antigo não vale.
    if let Some(s) = &mut st.slow
        && let Ok(list) = &mut std::sync::Arc::make_mut(s).disk_temps
    {
        for t in list.iter_mut().filter(|t| t.number == 7) {
            t.model = Some("Outro disco".into());
        }
    }
    let out = render(&mut st, 160, 48);
    assert!(!out.contains("47 °C"), "{out}");
    assert!(out.contains("39 °C"), "{out}");
}

#[test]
fn falha_do_pipe_com_jogo_aparece() {
    let mut st = State::new(1000);
    st.push_fast(fast(2));
    let mut s = game();
    s.pipe = fail("frametime pipe (another server running?): busy");
    if let Ok(g) = &mut s.game {
        g.source = crate::model::FrameSource::Approx;
    }
    st.push_fps(s);
    let out = render(&mut st, 160, 48);
    assert!(out.contains("approx. (frametime pipe failed)"), "{out}");
    assert!(out.contains("! frametime pipe (another server"), "{out}");
    assert!(!out.contains("game opened before wintop"), "{out}");
}

/// Frame gen pelo ETW: "FPS 190 · real 47 (4x)", fonte "ETW: exact", e os frames reais na
/// parte de baixo do gráfico de FPS (série alinhada com a do FPS).
#[test]
fn frame_gen_mostra_fps_real() {
    let mut st = State::new(1000);
    let mut s = game();
    if let Ok(g) = &mut s.game {
        g.source = crate::model::FrameSource::Etw;
        g.fps = Ok(190.0);
        g.framegen = Some(crate::model::FrameGen {
            real_fps: 47.0,
            multiplier: Some(4),
            effective: Some(4.0),
        });
    }
    st.push_fps(s);
    st.push_fast(fast(1));
    st.push_fast(fast(2));
    let out = render(&mut st, 160, 48);
    assert!(out.contains("ETW: exact"), "{out}");
    assert!(out.contains("FPS 190 · real 47 (4x)"), "{out}");
    // Frame gen dinâmico (razão efetiva diferente do multiplicador nominal).
    let mut dyn_fg = game();
    if let Ok(g) = &mut dyn_fg.game {
        g.source = crate::model::FrameSource::Etw;
        g.fps = Ok(150.0);
        g.framegen = Some(crate::model::FrameGen {
            real_fps: 60.0,
            multiplier: Some(4),
            effective: Some(2.5),
        });
    }
    st.push_fps(dyn_fg);
    st.push_fast(fast(3));
    let out = render(&mut st, 160, 48);
    assert!(out.contains("FPS 150 · real 60 (2.5x)"), "{out}");
    // Falha do ETW (sem frame gen): linha própria com a causa.
    let mut s = game();
    s.etw = fail("StartTrace: access denied");
    st.push_fps(s);
    let out = render(&mut st, 160, 48);
    assert!(out.contains("ETW frames"), "{out}");
    assert!(out.contains("access denied"), "{out}");
}

#[test]
fn troca_de_pid_do_jogo_nao_zera_o_historico() {
    // Jogos trocam de executável (launcher, tela de carregamento): só o `r` zera.
    let mut st = State::new(1000);
    let with = |pid: u32, fps: f64| {
        let mut s = game();
        if let Ok(g) = &mut s.game {
            g.pid = pid;
            g.fps = Ok(fps);
        }
        s
    };
    st.push_fps(with(1, 100.0));
    st.push_fast(fast(0));
    st.push_fps(with(2, 200.0));
    st.push_fast(fast(1));
    st.slow = Some(slow().into());
    let tela = render(&mut st, 160, 48);
    assert!(tela.contains("FPS 200  min 100 · max 200"), "{tela}");
    st.reset_session();
    let tela = render(&mut st, 160, 48);
    assert!(!tela.contains("min 100"), "{tela}");
}

#[test]
fn linhas_de_detalhe_nao_cortam_nada() {
    // As linhas quebram em vez de cortar (o "free" da VRAM era o que sumia).
    for (w, h) in [(160, 48), (210, 52), (240, 64)] {
        let out = render(&mut filled(), w, h);
        for want in [
            "free 5.0 GB",
            "kernel 4.0 MB",
            "rx 250.0 MB/s",
            "(NVML)",
            "video 2220/3090 MHz",
            "182004 handles",
            "frame 6.80 ms",
            "1000 ms tick",
        ] {
            assert!(out.contains(want), "{w}x{h} sem {want:?}:\n{out}");
        }
    }
}

#[test]
fn falha_de_temperatura_mostra_a_causa_inteira() {
    let mut st = filled();
    let cause = "SMART: IOCTL 0x2D1100: error 0x1F";
    if let Some(s) = &mut st.slow
        && let Ok(list) = &mut std::sync::Arc::make_mut(s).disk_temps
    {
        for t in list.iter_mut().filter(|t| t.number == 0) {
            t.celsius = Err(Missing::Fail(cause.into()));
        }
    }
    let out = render(&mut st, 160, 48);
    assert!(out.contains("! failed"), "{out}");
    assert!(out.contains(&format!("! E: temperature: {cause}")), "{out}");
}

#[test]
fn sem_jogo_fica_idle_com_os_graficos() {
    let mut st = filled();
    st.push_fps(Fps {
        rtss: Ok("shared memory 2.21".into()),
        pipe: Ok((8, 1)),
        etw: Ok("DXGI + Reflex markers"),
        game: Err(Missing::Neutral("no 3D game in focus".into())),
        hooked: vec![],
    });
    st.push_fast(fast(200));
    let out = render(&mut st, 160, 48);
    assert!(out.contains("game · idle"), "{out}");
    assert!(out.contains("FPS -"), "{out}");
    // O histórico continua: mínimo/máximo e o gráfico do último jogo.
    assert!(out.contains("min 144 · max 144"), "{out}");
    assert!(out.contains("no 3D game in focus"), "{out}");
}

#[test]
fn causa_longa_de_falha_quebra_sem_cortar() {
    // Causa que cabe sozinha na linha, mas não junto do rótulo (achado da revisão).
    let mut st = filled();
    let cause = "SMART: no temperature sensor (native or SMART 194/190)";
    if let Some(s) = &mut st.slow
        && let Ok(list) = &mut std::sync::Arc::make_mut(s).disk_temps
    {
        for t in list.iter_mut().filter(|t| t.number == 0) {
            t.celsius = Err(Missing::Fail(cause.into()));
        }
    }
    for (w, h) in [(140, 48), (160, 48), (210, 52)] {
        let out = render(&mut st, w, h);
        let flat: String = out.split('\n').collect::<Vec<_>>().join(" ");
        assert!(flat.contains("194/190)"), "{w}x{h}:\n{out}");
        assert!(flat.contains("! E: temperature: SMART:"), "{out}");
    }
}

// --- Abas Processos, GPU e Sensores ---

fn proc(pid: u32, name: &str, cpu: f64, mem_mb: u64) -> crate::model::Proc {
    let user = if pid <= 4 {
        Some(std::sync::Arc::from("NT AUTHORITY\\SYSTEM"))
    } else if name == "dwm.exe" {
        Some(std::sync::Arc::from("Window Manager\\DWM-1"))
    } else {
        Some(std::sync::Arc::from("DESKTOP\\user"))
    };
    let path = match name {
        _ if pid <= 4 => None,
        "dwm.exe" => Some(r"C:\Windows\System32\dwm.exe".to_string()),
        "firefox.exe" => Some(r"C:\Program Files\Mozilla Firefox\firefox.exe".to_string()),
        "Code.exe" => Some(r"C:\Program Files\Microsoft VS Code\Code.exe".to_string()),
        _ => Some(format!(r"D:\Games\{name}")),
    };
    crate::model::Proc {
        pid,
        parent: 4,
        name: name.into(),
        create: u64::from(pid) * 1000,
        cpu,
        mem: mem_mb * MB,
        commit: mem_mb * 2 * MB,
        threads: pid % 40 + 1,
        handles: pid % 900 + 10,
        io_read: f64::from(pid % 7) * 100_000.0,
        io_write: 0.0,
        disk_read: f64::from(pid % 5) * 40_000.0,
        disk_write: f64::from(pid % 3) * 10_000.0,
        user_time: u64::from(pid) * 1_000_000,
        kernel_time: u64::from(pid) * 200_000,
        peak_ws: (mem_mb + 200) * MB,
        virtual_size: (mem_mb * 4 + 512) * MB,
        hard_faults: pid % 500,
        base_priority: 8,
        session_id: u32::from(pid > 4),
        io_read_total: (mem_mb + 100) * MB,
        io_write_total: (mem_mb / 2 + 10) * MB,
        disk_read_total: Some((mem_mb + 20) * MB),
        disk_write_total: Some((mem_mb / 4 + 5) * MB),
        ctx_switches: Some(u64::from(pid) * 10_000),
        user,
        package: None,
        net: Some((f64::from(pid % 11) * 52_000.0, f64::from(pid % 4) * 7_000.0)),
        connections: Some(pid % 12),
        path,
    }
}

fn proc_list() -> Vec<crate::model::Proc> {
    vec![
        proc(4, "System", 0.4, 0),
        proc(4242, "deadlock.exe", 31.2, 6100),
        proc(1784, "dwm.exe", 2.1, 180),
        proc(9120, "firefox.exe", 4.7, 1450),
        proc(2244, "Code.exe", 1.3, 820),
        proc(
            15000,
            "um nome de processo bem comprido que não cabe.exe",
            0.0,
            3,
        ),
    ]
}

fn gpu_list() -> Vec<crate::model::GpuProc> {
    let p = |pid, name: &str, local, engines: Vec<(&str, f64)>| crate::model::GpuProc {
        pid,
        name: name.into(),
        local,
        non_local: local / 20,
        committed: local + local / 10,
        paged_override: None,
        engines: Ok(engines
            .into_iter()
            .map(|(k, v)| (k.to_string(), v))
            .collect()),
    };
    vec![
        p(1784, "dwm.exe", 546 * MB, vec![("3D", 3.0), ("Copy", 0.4)]),
        p(
            4242,
            "deadlock.exe",
            7 * GB,
            vec![("3D", 92.5), ("Copy", 4.0), ("VideoDecode", 0.0)],
        ),
        p(9120, "firefox.exe", 855 * MB, vec![("VideoDecode", 12.0)]),
        p(7000, "ollama.exe", 0, vec![("Compute_0", 0.0)]),
    ]
}

pub(crate) fn tab_state(tab: view::Tab) -> State {
    let mut st = filled();
    st.set_tab(tab);
    let mut s = slow();
    s.procs = Some(Arc::new(Ok(proc_list())));
    if let Ok(g) = &mut s.gpus {
        g[0].procs = Some(Arc::new(Ok(gpu_list())));
    }
    st.push_slow(s);
    st
}

#[test]
fn aba_processos() {
    let mut st = tab_state(view::Tab::Processes);
    insta::assert_snapshot!(render(&mut st, 140, 16));
}

#[test]
fn processes_tab_with_cpu_box() {
    let mut st = tab_state(view::Tab::Processes);
    insta::assert_snapshot!(render(&mut st, 140, 40));
}

#[test]
fn gpu_tab_with_gpu_box() {
    let mut st = tab_state(view::Tab::Gpu);
    insta::assert_snapshot!(render(&mut st, 160, 40));
}

/// The hardware box goes over the Processes and GPU tables from 35 body rows (23 for the box's
/// full detail plus 12 for the table); below that the tab is the table alone, as before.
#[test]
fn hardware_box_needs_35_body_rows() {
    for (tab, title) in [(view::Tab::Processes, "cpu · "), (view::Tab::Gpu, "gpu · ")] {
        let mut st = tab_state(tab);
        // Body = height - tab row - footer.
        assert!(
            render(&mut st, 160, 37).contains(title),
            "{tab:?} at 35 body rows"
        );
        let mut st = tab_state(tab);
        assert!(
            !render(&mut st, 160, 36).contains(title),
            "{tab:?} at 34 body rows"
        );
    }
}

#[test]
fn aba_gpu() {
    let mut st = tab_state(view::Tab::Gpu);
    st.runtimes.insert(
        1784,
        (
            "dwm.exe".into(),
            view::RuntimeStatus::Ready(Ok(vec!["D3D11", "D3D12"])),
        ),
    );
    insta::assert_snapshot!(render(&mut st, 160, 20));
}

#[test]
fn aba_sensores() {
    let mut st = tab_state(view::Tab::Sensors);
    insta::assert_snapshot!(render(&mut st, 160, 30));
}

#[test]
fn sensores_graficos_de_temperatura_historico_e_zoom() {
    let mut st = State::new(1000);
    // Simula 60 segundos de coleta (12 baldes de 5 s) com um pico curto de 88 °C no meio do balde.
    for tick in 0..60u32 {
        let mut f = fast(tick);
        let tctl = if tick == 27 {
            88.0
        } else {
            45.0 + f64::from(tick % 10)
        };
        if let Ok(s) = &mut f.cpu_sensors {
            s.tctl = Ok(tctl);
        }
        st.push_fast(f);
        if tick == 0 {
            st.push_slow(slow());
        }
    }
    st.set_tab(view::Tab::Sensors);
    // Modo dividido (padrão) em 160x30: mostra tabela + painel `temperatures` com todas as temps.
    let split = render(&mut st, 160, 30);
    assert!(split.contains("╭ temperatures "), "{split}");
    assert!(
        split.contains("CPU Tctl") && split.contains("GPU 0"),
        "{split}"
    );
    assert!(
        split.contains("Disk 0") && split.contains("Disk 7"),
        "{split}"
    );
    assert!(split.contains("5s/pt · 1m / 1h"), "{split}");

    // Modo gráficos em tela cheia (`z`): mostra escala `90°` e `20°` e dica `z table · esc back`.
    st.cycle_sensors_view();
    assert_eq!(st.sensors_view, view::SensorsView::GraphsOnly);
    let full = render(&mut st, 160, 30);
    assert!(full.contains("z table · esc back"), "{full}");
    assert!(full.contains("90°") && full.contains("20°"), "{full}");
    assert!(!full.contains("╭ sensors "), "{full}");

    // Modo só tabela (`z` de novo): esconde painel `temperatures`.
    st.cycle_sensors_view();
    assert_eq!(st.sensors_view, view::SensorsView::TableOnly);
    let table_only = render(&mut st, 160, 30);
    assert!(!table_only.contains("╭ temperatures "), "{table_only}");

    // Volta para Split e verifica que `r` zera o histórico de temperaturas junto com min/max.
    st.cycle_sensors_view();
    assert_eq!(st.sensors_view, view::SensorsView::Split);
    st.reset_session();
    let after_reset = render(&mut st, 160, 30);
    assert!(after_reset.contains("max 1h"), "{after_reset}");
}

#[test]
fn sensores_em_colunas_quando_nao_cabem() {
    let mut st = tab_state(view::Tab::Sensors);
    let out = render(&mut st, 160, 16);
    // Os grupos vão para a coluna ao lado em vez de sumir.
    for g in ["CPU", "GPU 0", "Disks", "Tctl", "Fan 2 RPM"] {
        assert!(out.contains(g), "{g}\n{out}");
    }
}

#[test]
fn abas_novas_sem_vazamento_em_qualquer_tamanho() {
    for tab in [view::Tab::Processes, view::Tab::Gpu, view::Tab::Sensors] {
        let mut st = tab_state(tab);
        for (w, h) in [
            (1, 1),
            (10, 3),
            (30, 8),
            (45, 12),
            (60, 24),
            (100, 30),
            (300, 100),
        ] {
            let _ = render(&mut st, w, h);
        }
        bordas_intactas(&mut st, 60, 24);
    }
}

#[test]
fn ordem_e_filtro_dos_processos() {
    let mut st = tab_state(view::Tab::Processes);
    let out = render(&mut st, 140, 16);
    let pos = |s: &str| out.find(s).unwrap_or_else(|| panic!("{s}\n{out}"));
    // CPU decrescente por padrão.
    assert!(pos("deadlock.exe") < pos("firefox.exe"));
    assert!(pos("firefox.exe") < pos("dwm.exe"));
    // Por nome (←), crescente.
    st.proc_table.sort = view::ProcCol::Name;
    let out = render(&mut st, 140, 16);
    let pos = |s: &str| out.find(s).unwrap_or_else(|| panic!("{s}\n{out}"));
    assert!(pos("Code.exe") < pos("deadlock.exe"));
    // Filtro por parte do nome, sem diferenciar maiúsculas.
    st.filter = "FIRE".into();
    let out = render(&mut st, 140, 16);
    assert!(
        out.contains("firefox.exe") && !out.contains("dwm.exe"),
        "{out}"
    );
    assert!(out.contains("1 of 6"), "{out}");
}

#[test]
fn selecao_fica_na_linha_entre_coletas() {
    let mut st = tab_state(view::Tab::Processes);
    let _ = render(&mut st, 140, 16);
    st.proc_table.cursor.down(1);
    let _ = render(&mut st, 140, 16);
    // 2º por CPU = firefox.
    assert_eq!(st.proc_table.cursor.pid(), Some(9120));
    // Nova coleta muda a ordem: a seleção fica na 2ª linha (a lista não pula atrás do
    // processo), agora com quem ocupa essa posição.
    let mut list = proc_list();
    list[3].cpu = 90.0;
    let mut s = slow();
    s.procs = Some(Arc::new(Ok(list.clone())));
    st.push_slow(s);
    let _ = render(&mut st, 140, 16);
    let mut by_cpu = list;
    by_cpu.sort_by(|a, b| b.cpu.total_cmp(&a.cpu));
    assert_eq!(st.proc_table.cursor.pid(), Some(by_cpu[1].pid));
    assert_ne!(st.proc_table.cursor.pid(), Some(9120));
    st.proc_table.cursor.end();
    let _ = render(&mut st, 140, 16);
    assert_eq!(st.proc_table.cursor.pid(), Some(15000));
}

#[test]
fn troca_de_aba_descarta_a_lista_velha() {
    let mut st = tab_state(view::Tab::Processes);
    st.set_tab(view::Tab::Overview);
    st.set_tab(view::Tab::Processes);
    let out = render(&mut st, 140, 16);
    assert!(out.contains("waiting for the first collection"), "{out}");
}

#[test]
fn protegidos_incluem_jogo_e_apps_com_hook() {
    let mut st = filled();
    let mut f = game();
    f.hooked = vec![1784, 4242];
    st.push_fps(f);
    let p = st.protected_pids().expect("RTSS rodando");
    assert!(p.contains(&1784) && p.contains(&4242), "{p:?}");
}

#[test]
fn sem_lista_do_rtss_nenhum_processo_e_aberto() {
    let mut st = tab_state(view::Tab::Gpu);
    // RTSS fechado: não há como saber qual processo é jogo.
    st.push_fps(Fps {
        rtss: fail("RTSS not running"),
        pipe: Ok((8, 0)),
        etw: Ok("DXGI + Reflex markers"),
        game: fail("RTSS not running"),
        hooked: vec![],
    });
    assert_eq!(st.protected_pids(), None);
    let _ = render(&mut st, 160, 20);
    assert!(
        st.request_runtimes().is_none(),
        "nenhuma leitura sem a lista do RTSS"
    );
    let (_, r) = st.runtimes.values().next().expect("resultado");
    assert!(
        matches!(
            r,
            view::RuntimeStatus::Ready(Err(Missing::Neutral(s))) if s.contains("waiting for RTSS")
        ),
        "{r:?}"
    );
}

#[test]
fn enter_usa_a_selecao_pendente() {
    let mut st = tab_state(view::Tab::Gpu);
    let _ = render(&mut st, 160, 20);
    // ↓ e Enter no mesmo lote de teclas (sem desenho no meio): vale o 2º da lista.
    st.gpu_table.cursor.down(1);
    let job = st.request_runtimes().expect("pedido de leitura");
    assert_eq!(job.pid, 9120);
    assert_eq!(
        job.create,
        Some(9120 * 1000),
        "identidade pelo instante de criação"
    );
    // 2º por uso de GPU = firefox (12% no decoder); ele não tem o hook no fixture.
    assert!(st.runtimes.contains_key(&9120), "{:?}", st.runtimes.keys());
}

#[test]
fn causa_longa_nos_sensores_quebra_sem_cortar() {
    let mut st = filled();
    let mut f = fast(3);
    f.cpu_sensors = fail(
        "PawnIO: module AMDFamily17.bin could not be loaded from the modules folder next to wintop.exe (error 0x80070002)",
    );
    st.push_fast(f);
    st.set_tab(view::Tab::Sensors);
    let out = render(&mut st, 100, 40);
    let flat: String = out
        .lines()
        .map(|l| l.trim_matches('"').trim_matches('│').trim())
        .collect::<Vec<_>>()
        .join(" ");
    assert!(flat.contains("(error 0x80070002)"), "{out}");
    assert!(!out.contains('…'), "{out}");
}

#[test]
fn rodape_nao_corta_atalho_no_meio() {
    for (tab, w) in [
        (view::Tab::Processes, 140),
        (view::Tab::Overview, 120),
        (view::Tab::Gpu, 100),
    ] {
        let mut st = tab_state(tab);
        let out = render(&mut st, w, 30);
        let footer = out.lines().last().expect("rodapé");
        assert!(!footer.contains("interwintop"), "{footer}");
        // Entre a ajuda e o estado há pelo menos 2 espaços.
        let i = footer.find("wintop ").expect("estado");
        assert!(footer[..i].ends_with("  "), "{footer}");
    }
}

#[test]
fn sensores_em_tela_larga_nao_cortam_nomes() {
    let mut st = tab_state(view::Tab::Sensors);
    for w in [200, 216, 230, 247, 300] {
        let out = render(&mut st, w, 60);
        assert!(
            out.contains("Disk 8 Microsoft Storage Space Device"),
            "{w}
{out}"
        );
    }
}

#[test]
fn sensores_com_texto_longo_e_causas_medias_nao_somem() {
    let mut st = filled();
    let mut f = fast(5);
    if let Ok(g) = &mut f.gpus {
        g[0].throttle = Ok(vec!["power cap", "HW slowdown", "SW thermal", "sync boost"]);
        g[0].temp_slowdown = fail("not supported by this GPU in NVML (0x3)");
    }
    st.push_fast(f);
    st.set_tab(view::Tab::Sensors);
    for (w, h) in [(158, 30), (120, 24), (90, 40), (200, 20), (60, 60)] {
        let out = render(&mut st, w, h);
        let flat: String = out
            .lines()
            .map(|l| l.trim_matches('"').trim_matches('│').trim())
            .collect::<Vec<_>>()
            .join(" ");
        assert!(!out.contains('…'), "{w}x{h}\n{out}");
        let complete = flat.contains("sync boost") && flat.contains("(0x3)");
        // Sem altura para tudo, o aviso diz quantos ficaram de fora.
        assert!(
            complete || out.contains("more (taller terminal)"),
            "{w}x{h}\n{out}"
        );
    }
}

#[test]
fn disco_removido_some_da_aba_sensores() {
    let mut st = tab_state(view::Tab::Sensors);
    let mut f = fast(7);
    if let Ok(d) = &mut f.disks {
        d.retain(|d| d.number != 7);
    }
    st.push_fast(f);
    let out = render(&mut st, 160, 40);
    assert!(!out.contains("Disk 7"), "{out}");
    assert!(out.contains("Disk 0"), "{out}");
}

// --- Invariante: toda falha contada no rodapé aparece em vermelho, inteira, em alguma aba ---

/// Uma alteração que põe uma falha com a causa `tag` numa métrica.
type Inject = Box<dyn Fn(&mut Fast, &mut Slow, &mut Fps, &str)>;

fn injections() -> Vec<(&'static str, Inject)> {
    fn f<T>(tag: &str) -> crate::model::Metric<T> {
        fail(format!("cause {tag} of the {}", tag.replace("TAG", "END")))
    }
    let cpu = |g: fn(&mut Cpu, &str)| -> Inject {
        Box::new(move |fa, _, _, t| {
            if let Ok(c) = &mut fa.cpu {
                g(c, t);
            }
        })
    };
    let gpu = |g: fn(&mut Gpu, &str)| -> Inject {
        Box::new(move |fa, _, _, t| {
            if let Ok(l) = &mut fa.gpus {
                g(&mut l[0], t);
            }
        })
    };
    let mem = |g: fn(&mut Memory, &str)| -> Inject {
        Box::new(move |fa, _, _, t| {
            if let Ok(m) = &mut fa.memory {
                g(m, t);
            }
        })
    };
    let disk = |g: fn(&mut Disk, &str)| -> Inject {
        Box::new(move |fa, _, _, t| {
            if let Ok(l) = &mut fa.disks {
                g(&mut l[0], t);
            }
        })
    };
    let game = |g: fn(&mut Game, &str)| -> Inject {
        Box::new(move |_, _, fp, t| {
            if let Ok(x) = &mut fp.game {
                g(x, t);
            }
        })
    };
    vec![
        ("cpu.name", cpu(|c, t| c.name = f(t))),
        ("cpu.topology", cpu(|c, t| c.topology = f(t))),
        ("cpu.usage", cpu(|c, t| c.usage = f(t))),
        ("cpu.kernel", cpu(|c, t| c.kernel = f(t))),
        (
            "cpu.usage+kernel",
            cpu(|c, t| {
                c.usage = f(t);
                c.kernel = f(t);
            }),
        ),
        ("cpu.per_logical", cpu(|c, t| c.per_logical = f(t))),
        (
            "cpu.freq_per_logical",
            cpu(|c, t| c.freq_per_logical = f(t)),
        ),
        (
            "sensors.ccds",
            Box::new(|fa, _, _, t| {
                if let Ok(s) = &mut fa.cpu_sensors {
                    s.ccds = f(t);
                }
            }),
        ),
        ("cpu.base", cpu(|c, t| c.base_mhz = f(t))),
        ("cpu.virt", cpu(|c, t| c.virtualization = f(t))),
        ("cpu.freq", cpu(|c, t| c.freq_mhz = f(t))),
        ("cpu.counts", cpu(|c, t| c.counts = f(t))),
        ("cpu.kernel_per", cpu(|c, t| c.kernel_per_logical = f(t))),
        (
            "sensors.tctl",
            Box::new(|fa, _, _, t| {
                if let Ok(s) = &mut fa.cpu_sensors {
                    s.tctl = f(t);
                }
            }),
        ),
        (
            "sensors.power",
            Box::new(|fa, _, _, t| {
                if let Ok(s) = &mut fa.cpu_sensors {
                    s.package_power = f(t);
                }
            }),
        ),
        ("mem.commit", mem(|m, t| m.commit = f(t))),
        ("mem.commit_peak", mem(|m, t| m.commit_peak = f(t))),
        ("mem.compressed", mem(|m, t| m.compressed = f(t))),
        ("mem.used", mem(|m, t| m.used = f(t))),
        ("mem.total", mem(|m, t| m.total = f(t))),
        ("mem.standby", mem(|m, t| m.standby = f(t))),
        ("mem.modified", mem(|m, t| m.modified = f(t))),
        ("mem.nonpaged", mem(|m, t| m.nonpaged_pool = f(t))),
        ("mem.paged", mem(|m, t| m.paged_pool = f(t))),
        ("mem.pagefile", mem(|m, t| m.pagefile_usage = f(t))),
        ("mem.paging", mem(|m, t| m.paging = f(t))),
        ("mem.hardware", mem(|m, t| m.hardware = f(t))),
        (
            "mem.hardware_reserved",
            mem(|m, t| m.hardware_reserved = f(t)),
        ),
        ("mem.bad_pages", mem(|m, t| m.bad_pages = f(t))),
        ("disk.model", disk(|d, t| d.model = f(t))),
        ("disk.bus", disk(|d, t| d.bus = f(t))),
        ("disk.ssd", disk(|d, t| d.ssd = f(t))),
        ("disk.capacity", disk(|d, t| d.capacity = f(t))),
        ("disk.free", disk(|d, t| d.free = f(t))),
        ("disk.pool_member", disk(|d, t| d.pool_member = f(t))),
        (
            "disk.io",
            disk(|d, t| {
                d.active = f(t);
                d.read = f(t);
                d.write = f(t);
                d.response = f(t);
                d.iops = f(t);
                d.queue = f(t);
            }),
        ),
        (
            "nic.send",
            Box::new(|fa, _, _, t| {
                if let Ok(l) = &mut fa.nics {
                    l[1].send = f(t);
                }
            }),
        ),
        (
            "nic.link",
            Box::new(|fa, _, _, t| {
                if let Ok(l) = &mut fa.nics {
                    l[0].link = f(t);
                }
            }),
        ),
        (
            "nic.errors",
            Box::new(|fa, _, _, t| {
                if let Ok(l) = &mut fa.nics {
                    l[1].errors = f(t);
                }
            }),
        ),
        (
            "nic.recv",
            Box::new(|fa, _, _, t| {
                if let Ok(l) = &mut fa.nics {
                    l[0].recv = f(t);
                }
            }),
        ),
        ("gpu.name", gpu(|g, t| g.name = f(t))),
        ("gpu.usage", gpu(|g, t| g.usage = f(t))),
        ("gpu.mem_activity", gpu(|g, t| g.mem_activity = f(t))),
        ("gpu.dedicated", gpu(|g, t| g.dedicated = f(t))),
        ("gpu.shared", gpu(|g, t| g.shared = f(t))),
        ("gpu.physical", gpu(|g, t| g.physical = f(t))),
        ("gpu.temp", gpu(|g, t| g.temp = f(t))),
        ("gpu.power", gpu(|g, t| g.power = f(t))),
        ("gpu.clock_graphics", gpu(|g, t| g.clock_graphics = f(t))),
        ("gpu.clock_sm", gpu(|g, t| g.clock_sm = f(t))),
        ("gpu.clock_video", gpu(|g, t| g.clock_video = f(t))),
        ("gpu.driver", gpu(|g, t| g.driver = f(t))),
        ("gpu.vbios", gpu(|g, t| g.vbios = f(t))),
        ("gpu.temp_slowdown", gpu(|g, t| g.temp_slowdown = f(t))),
        ("gpu.temp_margin", gpu(|g, t| g.temp_margin = f(t))),
        ("gpu.encoder", gpu(|g, t| g.encoder = f(t))),
        ("gpu.decoder", gpu(|g, t| g.decoder = f(t))),
        ("gpu.other_engine", gpu(|g, t| g.other_engine = f(t))),
        ("gpu.clock_mem", gpu(|g, t| g.clock_mem = f(t))),
        ("gpu.fans", gpu(|g, t| g.fans = f(t))),
        ("gpu.pcie_link", gpu(|g, t| g.pcie_link = f(t))),
        ("gpu.pstate", gpu(|g, t| g.pstate = f(t))),
        ("gpu.throttle", gpu(|g, t| g.throttle = f(t))),
        (
            "own.ws",
            Box::new(|fa, _, _, t| {
                if let Ok(o) = &mut fa.own {
                    o.private_ws = f(t);
                }
            }),
        ),
        (
            "own.cpu",
            Box::new(|fa, _, _, t| {
                if let Ok(o) = &mut fa.own {
                    o.cpu = f(t);
                }
            }),
        ),
        (
            "own.commit",
            Box::new(|fa, _, _, t| {
                if let Ok(o) = &mut fa.own {
                    o.commit = f(t);
                }
            }),
        ),
        (
            "slow.vram",
            Box::new(|_, sl, _, t| {
                if let Ok(l) = &mut sl.gpus {
                    l[0].vram = f(t);
                }
            }),
        ),
        (
            "slow.shared",
            Box::new(|_, sl, _, t| {
                if let Ok(l) = &mut sl.gpus {
                    l[0].shared = f(t);
                }
            }),
        ),
        (
            "slow.pcie_tx",
            Box::new(|_, sl, _, t| {
                if let Ok(l) = &mut sl.gpus {
                    l[0].pcie_tx = f(t);
                }
            }),
        ),
        (
            "slow.pcie_rx",
            Box::new(|_, sl, _, t| {
                if let Ok(l) = &mut sl.gpus {
                    l[0].pcie_rx = f(t);
                }
            }),
        ),
        (
            "slow.disktemp",
            Box::new(|_, sl, _, t| {
                if let Ok(l) = &mut sl.disk_temps {
                    l[0].celsius = f(t);
                }
            }),
        ),
        (
            "slow.diskhealth",
            Box::new(|_, sl, _, t| {
                if let Ok(l) = &mut sl.disk_temps {
                    l[0].health = f(t);
                }
            }),
        ),
        (
            "slow.disktemp.all",
            Box::new(|_, sl, _, t| sl.disk_temps = f(t)),
        ),
        ("game.resolution", game(|g, t| g.resolution = f(t))),
        ("game.fps", game(|g, t| g.fps = f(t))),
        ("game.frametime", game(|g, t| g.frametime = f(t))),
        ("game.gpu_time", game(|g, t| g.gpu_time = f(t))),
        ("game.lows", game(|g, t| g.lows = f(t))),
        ("game.bound", game(|g, t| g.bound = f(t))),
        ("rtss.pipe", Box::new(|_, _, fp, t| fp.pipe = f(t))),
        ("rtss.etw", Box::new(|_, _, fp, t| fp.etw = f(t))),
        ("power.battery", Box::new(|fa, _, _, t| fa.battery = f(t))),
    ]
}

/// As marcas do começo e do fim da causa aparecem em vermelho na tela (a causa pode estar
/// quebrada em linhas dentro de uma caixa: o fim visível prova que nada foi cortado).
fn red_text(st: &mut State, tags: &[String], tab: view::Tab, (w, h): (u16, u16)) -> bool {
    st.set_tab(tab);
    let mut t = Terminal::new(TestBackend::new(w, h)).expect("terminal de teste");
    t.draw(|fr| view::draw(fr, st)).expect("desenho");
    let buf = t.backend().buffer();
    let red_in_row = |y: u16, tag: &str| {
        let row: Vec<(String, ratatui::style::Color)> = (0..w)
            .map(|x| (buf[(x, y)].symbol().to_string(), buf[(x, y)].fg))
            .collect();
        let chars: Vec<char> = tag.chars().collect();
        (0..=row.len().saturating_sub(chars.len())).any(|i| {
            chars.iter().enumerate().all(|(k, c)| {
                row[i + k].0 == c.to_string() && row[i + k].1 == super::theme::th().fail
            })
        })
    };
    tags.iter().all(|tag| (0..h).any(|y| red_in_row(y, tag)))
}

#[test]
fn failing_sources_does_not_allocate() {
    for tab in [
        view::Tab::Overview,
        view::Tab::Sensors,
        view::Tab::Gpu,
        view::Tab::Processes,
    ] {
        let st = tab_state(tab);
        let (n, allocs) = crate::alloc_count::allocations(|| view::failing_sources(&st));
        std::hint::black_box(n);
        assert_eq!(allocs, 0, "{tab:?}");
    }
}

#[test]
fn toda_falha_contada_aparece_em_vermelho() {
    let mut problems = Vec::new();
    for (i, (name, inject)) in injections().into_iter().enumerate() {
        let tag = format!("TAG{i:02}");
        let mut fa = fast(3);
        let mut sl = slow();
        let mut fp = game();
        inject(&mut fa, &mut sl, &mut fp, &tag);
        let mut st = State::new(1000);
        st.push_fps(fp);
        st.push_fast(fa);
        st.push_slow(sl);
        let counted = view::failing_sources(&st);
        let tags = [tag.clone(), tag.replace("TAG", "END")];
        if counted == 0 {
            problems.push(format!("{name}: falha não contada no rodapé"));
        }
        // Em cada tamanho comum de terminal, a causa aparece inteira em alguma aba.
        for size in [(200, 60), (160, 48), (120, 40)] {
            let seen = [
                view::Tab::Overview,
                view::Tab::Sensors,
                view::Tab::Gpu,
                view::Tab::Processes,
            ]
            .into_iter()
            .any(|t| red_text(&mut st, &tags, t, size));
            if !seen {
                problems.push(format!(
                    "{name}: causa não aparece inteira em vermelho em {}x{}",
                    size.0, size.1
                ));
            }
        }
    }
    assert!(problems.is_empty(), "{problems:#?}");
}

#[test]
fn aviso_do_config_aparece_inteiro_sem_esconder_o_estado() {
    let mut st = filled();
    st.notice = Some(
        r"config: syntax error (TOML parse error at line 3, column 14 in C:\Users\someone\AppData\Roaming\wintop\config.toml); defaults, not saved".into(),
    );
    for w in [80, 120, 200] {
        let out = render(&mut st, w, 40);
        let flat: String = out
            .lines()
            .map(|l| l.trim_matches('"').trim())
            .collect::<Vec<_>>()
            .join(" ");
        assert!(flat.contains("defaults, not saved"), "{w}\n{out}");
        let footer = out.lines().last().expect("rodapé");
        assert!(footer.contains("all OK"), "{w}\n{footer}");
    }
}

#[test]
fn aba_gpu_ordena_por_coluna_e_filtra() {
    use super::view::gpu_tab::{GpuCol, sorted_gpu};
    let list = gpu_list();
    let pids = |v: Vec<&crate::model::GpuProc>| v.iter().map(|p| p.pid).collect::<Vec<_>>();
    // Padrão: GPU% decrescente.
    assert_eq!(
        pids(sorted_gpu(&list, GpuCol::default(), false, "")),
        [4242, 9120, 1784, 7000]
    );
    // VRAM decrescente; invertida, crescente.
    assert_eq!(
        pids(sorted_gpu(&list, GpuCol::Vram, false, "")),
        [4242, 9120, 1784, 7000]
    );
    assert_eq!(
        pids(sorted_gpu(&list, GpuCol::Vram, true, "")),
        [7000, 1784, 9120, 4242]
    );
    // Nome crescente e filtro por nome ou PID.
    assert_eq!(
        pids(sorted_gpu(&list, GpuCol::Name, false, "")),
        [4242, 1784, 9120, 7000]
    );
    assert_eq!(pids(sorted_gpu(&list, GpuCol::Gpu, false, "FIRE")), [9120]);
    assert_eq!(pids(sorted_gpu(&list, GpuCol::Gpu, false, "1784")), [1784]);
    // ←→ percorre todas as colunas e volta.
    let mut t = view::TableState::<GpuCol>::default();
    for _ in 0..11 {
        t.next_sort();
    }
    assert_eq!(t.sort, GpuCol::default());
}

fn history(values: &[f64]) -> view::MiniHistory {
    let mut h = view::MiniHistory::new(values[0]);
    for &v in &values[1..] {
        h.push(v);
    }
    h
}

#[test]
fn ajuda_e_pausa_aparecem() {
    let mut st = filled();
    st.modal = view::Modal::Help { offset: 0, max: 0 };
    let out = render(&mut st, 160, 48);
    assert!(
        out.contains("any key closes") && out.contains("pause the screen"),
        "{out}"
    );
    // A ajuda inteira cabe num terminal de 120x30 (o conhost do atalho).
    let small = render(&mut st, 120, 30);
    assert!(small.contains("gray = expected state"), "{small}");
    st.modal = view::Modal::None;
    st.paused = true;
    let out = render(&mut st, 160, 48);
    assert!(
        out.lines().next().is_some_and(|l| l.contains("PAUSED")),
        "{out}"
    );
}

#[test]
fn discos_com_iops_e_fila_em_tela_larga() {
    let mut st = filled();
    let out = render(&mut st, 320, 80);
    assert!(
        out.contains("iops") && out.contains("  q      temp│"),
        "{out}"
    );
    // Em 160 colunas, sem IOPS e fila (o resto não encolhe por causa deles).
    let out = render(&mut st, 160, 48);
    assert!(!out.contains("iops"), "{out}");
}

#[test]
fn falha_prevista_do_smart_aparece_em_vermelho() {
    let mut st = filled();
    if let Some(Ok(l)) = st
        .slow
        .as_mut()
        .map(|s| &mut std::sync::Arc::make_mut(s).disk_temps)
    {
        l[0].health = Ok(true);
    }
    let out = render(&mut st, 200, 60);
    assert!(out.contains("the drive predicts a failure"), "{out}");
    st.set_tab(view::Tab::Sensors);
    let out = render(&mut st, 200, 60);
    assert!(out.contains("FAILURE PREDICTED"), "{out}");
}

#[test]
fn baloes_de_afinidade_e_prioridade_desenham_em_varios_tamanhos() {
    use crate::collect::proc_ctl::{AffinityInfo, Priority, ProcTarget};
    let targets = vec![
        ProcTarget {
            pid: 9120,
            name: "firefox.exe".into(),
            create: 100,
        },
        ProcTarget {
            pid: 9121,
            name: "firefox.exe".into(),
            create: 200,
        },
        ProcTarget {
            pid: 9122,
            name: "firefox.exe".into(),
            create: 300,
        },
    ];
    let mut st = tab_state(view::Tab::Processes);
    st.modal = view::Modal::Affinity(view::AffinityUi::new(
        targets.clone(),
        AffinityInfo {
            process_mask: 0x00FF,
            system_mask: 0xFFFF,
            group_count: 1,
        },
        true,
    ));
    let out = render(&mut st, 120, 30);
    assert!(
        out.contains("CPU affinity · firefox.exe (PID 9120)"),
        "{out}"
    );
    assert!(out.contains("8/16 threads"), "{out}");
    assert!(out.contains("Process tree (3)"), "{out}");
    assert!(out.contains("[x] 00") && out.contains("[ ] 15"), "{out}");
    assert!(matches!(
        st.hits.modal,
        Some(view::ModalHit::Affinity { .. })
    ));
    insta::assert_snapshot!("balao_afinidade", out);

    // 64 threads em terminal mínimo (60x12) e normal (80x24): nunca entra em pânico nem vaza.
    st.modal = view::Modal::Affinity(view::AffinityUi::new(
        targets.clone(),
        AffinityInfo {
            process_mask: u64::MAX,
            system_mask: u64::MAX,
            group_count: 1,
        },
        true,
    ));
    for (w, h) in [(60, 12), (80, 24), (120, 30), (160, 48)] {
        let out = render(&mut st, w, h);
        assert!(out.contains("64/64 threads"), "{w}x{h}\n{out}");
    }

    // Prioridade + confirmação Realtime.
    let mut pri = view::PriorityUi::new(targets, Priority::Normal);
    st.modal = view::Modal::Priority(pri.clone());
    let out = render(&mut st, 120, 30);
    assert!(
        out.contains("process priority · firefox.exe (PID 9120)"),
        "{out}"
    );
    assert!(out.contains("Normal") && out.contains("(current)"), "{out}");
    assert!(out.contains("Process tree (3)"), "{out}");
    assert!(matches!(
        st.hits.modal,
        Some(view::ModalHit::Priority { .. })
    ));
    insta::assert_snapshot!("balao_prioridade", out);

    pri.selected = 0;
    pri.confirm_realtime = true;
    st.modal = view::Modal::Priority(pri);
    let out = render(&mut st, 80, 24);
    assert!(out.contains("Realtime can freeze the system"), "{out}");
    assert!(out.contains("y apply realtime"), "{out}");
}

#[test]
fn confirmacao_de_encerrar_processo() {
    let mut st = tab_state(view::Tab::Processes);
    let _ = render(&mut st, 160, 48);
    let p = st.selected_proc().expect("linha selecionada");
    st.modal = view::Modal::ConfirmEnd {
        pid: p.pid,
        name: p.name.clone(),
        create: p.create,
    };
    let out = render(&mut st, 160, 48);
    assert!(
        out.contains(&format!("End {} (PID {})", p.name, p.pid)),
        "{out}"
    );
    assert!(
        out.contains("y end process") && out.contains("n / esc cancel"),
        "{out}"
    );
    // A mensagem do resultado aparece e some ao expirar.
    st.modal = view::Modal::None;
    st.toast = Some(view::Toast {
        text: "ended x.exe (PID 1)".into(),
        err: false,
        at: std::time::Instant::now(),
    });
    assert!(render(&mut st, 160, 48).contains("ended x.exe (PID 1)"));
    st.toast = Some(view::Toast {
        text: "old".into(),
        err: false,
        at: std::time::Instant::now() - view::TOAST_FOR,
    });
    assert!(st.expire_toast(std::time::Instant::now()));
    assert!(!render(&mut st, 160, 48).contains("old"));
}

#[test]
fn pergunta_de_atualizacao() {
    let mut st = tab_state(view::Tab::Overview);
    st.modal = view::Modal::Update(view::UpdateUi::Offer("9.0.0".into()));
    let out = render(&mut st, 160, 48);
    assert!(
        out.contains(&format!(
            "wintop 9.0.0 is available (this is {}). Update now?",
            env!("CARGO_PKG_VERSION")
        )),
        "{out}"
    );
    assert!(out.contains("y update and restart") && out.contains("n / esc not now"));
    st.modal = view::Modal::Update(view::UpdateUi::Applying("9.0.0".into()));
    let out = render(&mut st, 160, 48);
    assert!(out.contains("Downloading wintop 9.0.0..."), "{out}");
    // Em pt-BR, tudo traduzido; e cabe numa tela de 80 colunas sem cortar.
    let _lang = LangGuard::set(crate::i18n::Lang::PtBr);
    st.modal = view::Modal::Update(view::UpdateUi::Offer("9.0.0".into()));
    let out = render(&mut st, 120, 30);
    drop(_lang);
    assert!(
        out.contains("está disponível (esta é a") && out.contains("Atualizar agora?"),
        "{out}"
    );
    assert!(out.contains("atualizar e reiniciar") && out.contains("agora não"));
}

#[test]
fn arvore_de_processos() {
    use super::view::procs_tab::{ProcCol, tree};
    let p = |pid, parent, create, name: &str, cpu| crate::model::Proc {
        pid,
        parent,
        name: name.into(),
        create,
        cpu,
        ..proc(pid, name, cpu, 1)
    };
    let list = vec![
        p(100, 4, 10, "explorer.exe", 1.0),
        p(200, 100, 20, "wt.exe", 2.0),
        p(300, 200, 30, "pwsh.exe", 5.0),
        p(310, 200, 31, "cargo.exe", 9.0),
        // Pai com o PID 100, mas criado depois do "pai": o PID foi reaproveitado; é raiz.
        p(400, 999, 5, "orphan.exe", 0.5),
        p(999, 1, 50, "newer.exe", 0.1),
    ];
    let rows: Vec<String> = tree(&list, ProcCol::Cpu, false)
        .into_iter()
        .map(|(p, pre)| format!("{pre}{}", p.name))
        .collect();
    assert_eq!(
        rows,
        [
            "explorer.exe",
            "╰─ wt.exe",
            "   ├─ cargo.exe",
            "   ╰─ pwsh.exe",
            "orphan.exe",
            "newer.exe",
        ]
    );
}

#[test]
fn mouse_abas_cabecalho_linhas_e_rodinha() {
    use ratatui::crossterm::event::{KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
    let ev = |kind, column, row| MouseEvent {
        kind,
        column,
        row,
        modifiers: KeyModifiers::NONE,
    };
    let click = |c, r| ev(MouseEventKind::Down(MouseButton::Left), c, r);
    let mut st = tab_state(view::Tab::Processes);
    let _ = render(&mut st, 160, 48);
    // Clique na aba GPU (na barra do topo).
    let (x0, _, _) = *st
        .hits
        .tabs
        .iter()
        .find(|(_, _, t)| *t == view::Tab::Gpu)
        .expect("aba GPU");
    assert_eq!(
        st.on_mouse(click(x0 + 1, 0), &[]),
        (
            true,
            vec![view::Effect::SetView(crate::model::View {
                procs: false,
                gpu: true,
                conns: false,
                net: false,
                full_procs: true,
            })]
        )
    );
    assert_eq!(st.tab, view::Tab::Gpu);
    // Volta à aba Processos com a lista já coletada.
    let mut st = tab_state(view::Tab::Processes);
    let _ = render(&mut st, 160, 48);
    let h = st.hits.list.as_ref().expect("lista desenhada");
    let (hy, body) = (h.header_y, h.body);
    let (name_x, _, _) = *h
        .cols
        .iter()
        .find(|(_, _, i)| *i == 1)
        .expect("coluna Name");
    // Cabeçalho: Name ordena; de novo, inverte.
    let _ = st.on_mouse(click(name_x, hy), &[]);
    assert_eq!(
        st.proc_table.sort,
        view::ProcCol::from_index(1).expect("Name")
    );
    let _ = st.on_mouse(click(name_x, hy), &[]);
    assert!(st.proc_table.reverse);
    // Linha: a 3ª linha visível fica selecionada.
    let _ = st.on_mouse(click(body.x + 2, body.y + 2), &[]);
    let _ = render(&mut st, 160, 48);
    let sel = st.selected_proc().expect("selecionado");
    let list = st.procs.as_deref().unwrap().as_ref().unwrap();
    let rows = super::view::procs_tab::proc_rows(&st, list);
    assert_eq!(sel.pid, list[rows[2].idx as usize].pid);
    // Rodinha: desce 3 linhas.
    let _ = st.on_mouse(ev(MouseEventKind::ScrollDown, 10, 10), &[]);
    let _ = render(&mut st, 160, 48);
    let after = st.selected_proc().expect("selecionado");
    let list = st.procs.as_deref().unwrap().as_ref().unwrap();
    let rows = super::view::procs_tab::proc_rows(&st, list);
    let pos = rows
        .iter()
        .position(|r| list[r.idx as usize].pid == after.pid)
        .expect("na lista");
    assert_eq!(pos, (2 + 3).min(rows.len() - 1));
}

#[test]
fn zoom_amplia_uma_caixa_e_volta() {
    let mut st = filled();
    let mut z = None;
    let mut names = Vec::new();
    loop {
        z = view::Zoom::next(z, false);
        let Some(zz) = z else { break };
        names.push(zz.name());
        st.set_zoom(z);
        let out = render(&mut st, 160, 48);
        assert!(out.contains(&format!("zoom: {}", zz.name())), "{out}");
    }
    assert_eq!(names, ["cpu + memory", "gpu", "net", "disks", "game"]);
    // Ampliada, a caixa dos discos mostra todos (sem "+N more").
    st.set_zoom(Some(view::Zoom::Disks));
    let out = render(&mut st, 120, 30);
    assert!(!out.contains("more"), "{out}");
    st.set_zoom(None);
    assert!(!render(&mut st, 160, 48).contains("zoom:"));
}

#[test]
fn sensores_rolam_quando_nao_cabem() {
    let mut st = tab_state(view::Tab::Sensors);
    // Tão baixo que nem com colunas cabe tudo: há linhas de fora e a rolagem anda.
    let out = render(&mut st, 60, 12);
    assert!(st.sensors.overflow, "{out}");
    let first = out.lines().nth(4).unwrap_or_default().to_string();
    st.sensors.offset = 3;
    let out = render(&mut st, 60, 12);
    assert!(out.contains("from row 4"), "{out}");
    assert_ne!(out.lines().nth(4).unwrap_or_default(), first);
    // Com espaço, sem rolagem.
    st.sensors.offset = 0;
    let _ = render(&mut st, 200, 60);
    assert!(!st.sensors.overflow);
}

/// Segunda GPU, sem NVML (AMD), como o coletor a monta: uso, encode, decode e VRAM pelo DXGI e
/// pelo PDH; o resto com o motivo.
fn amd_gpu() -> Gpu {
    let why = Missing::Neutral("needs NVML (NVIDIA only)".into());
    let mut g = gpu();
    g.index = 1;
    g.no_nvml = Some(why.clone());
    g.name = Ok("AMD Radeon RX 7900 XTX".into());
    g.driver = Ok("32.0.21025.1024".into());
    g.vbios = Err(why.clone());
    g.usage = Ok(12);
    g.encoder = neutral("no video encode engine reported");
    g.decoder = Ok(3);
    g.mem_activity = Err(why.clone());
    g.dedicated = Ok((2 * GB, 24 * GB));
    g.physical = Err(why.clone());
    g.temp = Err(why.clone());
    g.temp_slowdown = Err(why.clone());
    g.temp_margin = Err(why.clone());
    g.clock_graphics = Err(why.clone());
    g.clock_sm = Err(why.clone());
    g.clock_mem = Err(why.clone());
    g.clock_video = Err(why.clone());
    g.power = Err(why.clone());
    g.fans = Err(why.clone());
    g.pcie_link = Err(why.clone());
    g.pstate = Err(why.clone());
    g.throttle = Err(why);
    g
}

/// Estado com duas GPUs (a NVIDIA do NVML e a AMD sem ele) na aba `tab`.
fn two_gpus(tab: view::Tab) -> State {
    let mut st = State::new(1000);
    for i in 0..120 {
        let mut f = fast(i);
        if let Ok(l) = &mut f.gpus {
            l.push(amd_gpu());
        }
        st.push_fast(f);
        st.push_fps(game());
    }
    st.set_tab(tab);
    let mut s = slow();
    s.procs = Some(Arc::new(Ok(proc_list())));
    if let Ok(g) = &mut s.gpus {
        g[0].procs = Some(Arc::new(Ok(gpu_list())));
        let why = Missing::Neutral("needs NVML (NVIDIA only)".into());
        let mut amd = g[0].clone();
        amd.index = 1;
        amd.pcie_tx = Err(why.clone());
        amd.pcie_rx = Err(why);
        amd.procs = Some(Arc::new(Ok(gpu_list().into_iter().take(2).collect())));
        g.push(amd);
    }
    st.push_slow(s);
    st
}

/// Tecla `g`: a caixa da GPU troca de placa, com a posição no título e os campos do NVML numa
/// linha só.
#[test]
fn geral_segunda_gpu_sem_nvml() {
    let mut st = two_gpus(view::Tab::Overview);
    let first = render(&mut st, 160, 48);
    assert!(first.contains("gpu 1/2 · NVIDIA GeForce RTX 5070 Ti"));
    assert!(first.contains("g next gpu"));
    st.next_gpu();
    insta::assert_snapshot!(render(&mut st, 160, 48));
    // Volta à primeira.
    st.next_gpu();
    assert!(render(&mut st, 160, 48).contains("gpu 1/2"));
}

#[test]
fn aba_gpu_segunda_gpu() {
    let mut st = two_gpus(view::Tab::Gpu);
    st.next_gpu();
    // A última coleta lenta já trouxe a lista de todas as GPUs: a da nova aparece na hora.
    let expected = st
        .slow
        .as_ref()
        .and_then(|s| s.gpus.as_ref().ok())
        .and_then(|l| l.get(1))
        .and_then(|g| g.procs.clone());
    assert_eq!(st.gpu_procs, expected);
    let mut s = (*st.slow.clone().expect("coleta lenta")).clone();
    s.procs = Some(Arc::new(Ok(proc_list())));
    st.push_slow(s);
    insta::assert_snapshot!(render(&mut st, 160, 20));
}

#[test]
fn sensores_de_gpu_sem_nvml_numa_linha() {
    let mut st = two_gpus(view::Tab::Sensors);
    let out = render(&mut st, 200, 60);
    assert!(out.contains("NVML sensors"));
    assert!(out.contains("AMD Radeon RX 7900 XTX"));
}

/// Uma GPU só: a tecla não faz nada e o título não mostra posição.
#[test]
fn uma_gpu_sem_seletor() {
    let mut st = filled();
    st.next_gpu();
    assert_eq!(st.gpu_sel, 0);
    let out = render(&mut st, 160, 48);
    assert!(!out.contains("next gpu"));
    assert!(!out.contains("gpu 1/"));
}

/// Restaura `Lang::EnUs` no `Drop` mesmo em caso de pânico em teste de `pt-BR`.
struct LangGuard;

impl LangGuard {
    fn set(lang: crate::i18n::Lang) -> Self {
        crate::i18n::set(lang);
        Self
    }
}

impl Drop for LangGuard {
    fn drop(&mut self) {
        crate::i18n::set(crate::i18n::Lang::EnUs);
    }
}

/// Interface em português do Brasil (`language = "pt-BR"`): textos traduzidos, vírgula decimal,
/// nomes e números intactos.
fn pt_br(mut st: State, w: u16, h: u16) -> String {
    let _lang = LangGuard::set(crate::i18n::Lang::PtBr);
    render(&mut st, w, h)
}

#[test]
fn geral_pt_br() {
    insta::assert_snapshot!(pt_br(filled(), 160, 48));
}

#[test]
fn abas_pt_br() {
    let p = pt_br(tab_state(view::Tab::Processes), 140, 16);
    let g = pt_br(tab_state(view::Tab::Gpu), 160, 20);
    let s = pt_br(tab_state(view::Tab::Sensors), 160, 30);
    insta::assert_snapshot!(format!("{p}\n{g}\n{s}"));
}

/// O filtro é o que o usuário digitou: não passa pela tradução ("free" não vira "livre").
#[test]
fn filtro_pt_br_sem_traducao() {
    let mut st = tab_state(view::Tab::Processes);
    st.filter = "free".into();
    let out = pt_br(st, 140, 16);
    assert!(out.contains("filtro: free"), "{out}");
}

/// Toda tela em pt-BR passa pelo `tr` sem texto esquecido (o "free space" da 1.4.7 escapou
/// porque só os estados neutros eram conferidos). Siglas e nomes iguais nos dois idiomas ficam
/// em `SAME_IN_PT_BR`.
#[test]
fn pt_br_sem_texto_esquecido() {
    let screens = || {
        let mut out = Vec::new();
        out.push(pt_br(filled(), 160, 48));
        out.push(pt_br(filled(), 80, 24));
        for zoom in [
            view::Zoom::Cpu,
            view::Zoom::Gpu,
            view::Zoom::Net,
            view::Zoom::Disks,
            view::Zoom::Game,
        ] {
            let mut st = filled();
            st.set_zoom(Some(zoom));
            out.push(pt_br(st, 160, 48));
        }
        for tab in [
            view::Tab::Processes,
            view::Tab::Gpu,
            view::Tab::Sensors,
            view::Tab::Events,
        ] {
            out.push(pt_br(tab_state(tab), 160, 30));
            out.push(pt_br(two_gpus(tab), 160, 30));
        }
        // Populated Events tab in pt-BR (all event kinds).
        {
            let st = sample_events_state();
            out.push(pt_br(st, 120, 24));
        }
        // Overview game box with CPU busy/wait and approx Reflex render latency in pt-BR.
        {
            let mut st = filled();
            let mut g = game();
            if let Ok(gm) = &mut g.game {
                gm.cpu_time = Some((4.8, 2.16));
                gm.render_latency_ms = Some(12.4);
            }
            st.push_fps(g);
            out.push(pt_br(st, 160, 48));
        }
        let mut st = filled();
        st.modal = view::Modal::Help { offset: 0, max: 0 };
        out.push(pt_br(st, 160, 60));
        let mut st = tab_state(view::Tab::Processes);
        let _ = render(&mut st, 160, 48);
        if let Some(p) = st.selected_proc() {
            st.modal = view::Modal::ConfirmEnd {
                pid: p.pid,
                name: p.name.clone(),
                create: p.create,
            };
            out.push(pt_br(st, 160, 48));
        }
        // Balões de afinidade (com aviso e árvore) e prioridade (com confirmação Realtime) em pt-BR.
        let targets = vec![
            crate::collect::proc_ctl::ProcTarget {
                pid: 9120,
                name: "firefox.exe".into(),
                create: 100,
            },
            crate::collect::proc_ctl::ProcTarget {
                pid: 9121,
                name: "firefox.exe".into(),
                create: 200,
            },
        ];
        {
            let mut st = tab_state(view::Tab::Processes);
            let mut ui = view::AffinityUi::new(
                targets.clone(),
                crate::collect::proc_ctl::AffinityInfo {
                    process_mask: 0x00FF,
                    system_mask: 0xFFFF,
                    group_count: 1,
                },
                true,
            );
            ui.warn = Some("select at least one CPU thread");
            st.modal = view::Modal::Affinity(ui);
            out.push(pt_br(st, 120, 30));
        }
        {
            let mut st = tab_state(view::Tab::Processes);
            let mut ui = view::PriorityUi::new(targets, crate::collect::proc_ctl::Priority::Normal);
            st.modal = view::Modal::Priority(ui.clone());
            out.push(pt_br(st, 120, 30));

            let mut st2 = tab_state(view::Tab::Processes);
            ui.selected = 0;
            ui.confirm_realtime = true;
            st2.modal = view::Modal::Priority(ui);
            out.push(pt_br(st2, 120, 30));
        }
        // Aba Sensores nos modos de gráficos ampliados e só tabela em pt-BR.
        for mode in [view::SensorsView::GraphsOnly, view::SensorsView::TableOnly] {
            let mut st = tab_state(view::Tab::Sensors);
            st.sensors_view = mode;
            out.push(pt_br(st, 160, 30));
        }
        for u in [
            view::UpdateUi::Offer("9.0.0".into()),
            view::UpdateUi::Applying("9.0.0".into()),
        ] {
            let mut st = tab_state(view::Tab::Overview);
            st.modal = view::Modal::Update(u);
            out.push(pt_br(st, 120, 30));
        }
        // All 5 sections of the Options menu in pt-BR (wide and narrow).
        for sec in view::OptionsSection::ALL {
            let mut st = filled();
            st.prefs.theme = "default".into();
            st.modal = view::Modal::Options(view::OptionsUi {
                section: sec,
                focus: view::OptionsFocus::Items,
                row: 0,
            });
            out.push(pt_br(st, 120, 30));
        }
        // Docked Process Detail drawer in pt-BR (with package, disk counters, and idle command).
        {
            let mut st = tab_state(view::Tab::Processes);
            let mut p = proc(9120, "firefox.exe", 4.7, 1450);
            p.package = Some("Mozilla.Firefox_130.0_x64".into());
            let mut ui = view::ProcDetailUi::new(p, Some("explorer.exe".into()));
            ui.path =
                view::DetailPath::Ready(Ok(r"C:\Program Files\Mozilla Firefox\firefox.exe".into()));
            ui.started_at = Some("2026-12-12 09:14".into());
            ui.elapsed_secs = Some(3 * 3600 + 12 * 60);
            st.proc_detail = Some(Box::new(ui));
            out.push(pt_br(st, 120, 30));
        }
        // Docked GPU Process Detail drawer in pt-BR.
        {
            out.push(pt_br(sample_gpu_detail_state(), 120, 30));
        }
        out
    };
    let missed = crate::i18n::misses::record(|| {
        std::hint::black_box(screens());
        // GPU AMD APU (ADLX + ADL2): valida que nenhum texto novo escapa sem tradução pt-BR.
        let amd_state = |tab| {
            let mut st = filled();
            st.tab = tab;
            if let Some(f) = st.fast.as_mut().map(std::sync::Arc::make_mut)
                && let Ok(nics) = &mut f.nics
            {
                nics.push(Nic {
                    alias: "Wi-Fi".into(),
                    description: "RZ616 Wi-Fi 6E 160MHz".into(),
                    link: Ok(1_201_000_000),
                    send: Ok(50_000.0),
                    recv: Ok(250_000.0),
                    errors: Ok((0, 0)),
                    wifi: Some(WifiInfo {
                        ssid: "HomeNet".into(),
                        standard: "Wi-Fi 6",
                        band: Some("5 GHz"),
                        channel: Some(149),
                        signal_pct: 90,
                        rssi_dbm: Some(-40),
                        tx_rate_bps: 1_201_000_000,
                        rx_rate_bps: 866_000_000,
                        security: "WPA2",
                    }),
                });
            }
            if let Some(f) = st.fast.as_mut().map(std::sync::Arc::make_mut)
                && let Ok(gpus) = &mut f.gpus
            {
                gpus[0] = Gpu {
                    index: 0,
                    no_nvml: None,
                    power_is_apu: true,
                    name: Ok("AMD Radeon(TM) Graphics".into()),
                    driver: Ok("32.0.21045.29003".into()),
                    vbios: Ok("032.017.000.055".into()),
                    usage: Ok(24),
                    mem_activity: neutral("not reported by AMD driver"),
                    dedicated: Ok((915 * MB, 995 * MB)),
                    shared: Ok((1800 * MB, 7577 * MB)),
                    physical: neutral("not reported by AMD driver"),
                    temp: Ok(73),
                    temp_slowdown: neutral("not reported by AMD driver"),
                    temp_margin: neutral("not reported by AMD driver"),
                    clock_graphics: Ok((200, 0)),
                    clock_sm: neutral("not applicable (AMD)"),
                    clock_mem: Ok((2400, 0)),
                    clock_video: Ok((12, 0)),
                    power: Ok((25.0, 0.0)),
                    fans: neutral("integrated GPU (no dedicated fan)"),
                    pcie_link: Ok((4, 16)),
                    encoder: Ok(18),
                    decoder: Ok(18),
                    unified_video: true,
                    other_engine: Ok(("Copy".into(), 3)),
                    other_engine_2: Ok(("Compute 0".into(), 1)),
                    pstate: neutral("not applicable (AMD)"),
                    throttle: Ok(vec!["power cap"]),
                };
            }
            if let Some(s) = st.slow.as_mut().map(std::sync::Arc::make_mut)
                && let Ok(gpus) = &mut s.gpus
            {
                gpus[0].pcie_tx = neutral("not reported by AMD driver");
                gpus[0].pcie_rx = neutral("not reported by AMD driver");
            }
            st
        };
        std::hint::black_box(pt_br(amd_state(view::Tab::Overview), 160, 48));
        std::hint::black_box(pt_br(amd_state(view::Tab::Sensors), 160, 30));
    });
    let missed: Vec<&String> = missed
        .iter()
        .filter(|m| !is_value_or_acronym(m))
        .filter(|m| !SAME_IN_PT_BR.contains(&m.as_str()))
        .collect();
    assert!(
        missed.is_empty(),
        "sem tradução pt-BR (traduzir em i18n::PT_BR ou, se for igual em português, listar em          SAME_IN_PT_BR): {missed:#?}"
    );
}

/// Valores e siglas que passam pelo `tr` junto com os rótulos: números, unidades, "CPU", "C0".
fn is_value_or_acronym(m: &str) -> bool {
    if m.chars().any(|c| c.is_ascii_digit()) {
        return true;
    }
    let words: Vec<&str> = m
        .split(|c: char| !c.is_alphabetic())
        .filter(|w| !w.is_empty())
        .collect();
    words
        .iter()
        .all(|w| w.chars().count() <= 2 || w.chars().all(char::is_uppercase))
}

/// Textos que o `tr` recebe e que ficam iguais em pt-BR: termos técnicos de uso corrente
/// (frametime, kernel, handles), nomes de engine do driver (Copy, encode) e abreviações.
const SAME_IN_PT_BR: &[&str] = &[
    "/  esc",
    "Clock",
    "Codec",
    "codec",
    "Comp",
    "compute",
    "Copy",
    "Dec",
    "Driver",
    "ETW, pipe",
    "Enc",
    "Engines",
    "Enter",
    "FT, lows",
    "Handles",
    "Interface",
    "Mouse",
    "Normal",
    "P-state",
    "PCIe",
    "PCIe RX",
    "PCIe TX",
    "Runtimes",
    "Sensor",
    "Storage Space",
    "Tctl",
    "cap",
    "Tctl, CCD",
    "Threads",
    "app",
    "bits",
    "braille",
    "bytes",
    "clk",
    "compositor",
    "copy",
    "cpu",
    "decode",
    "decoder",
    "del",
    "e, del",
    "encode",
    "encoder",
    "enter",
    "enter/esc",
    "esc",
    "frametime",
    "gpu",
    "handles",
    "kern",
    "kernel",
    "virtual",
    "link",
    "mem",
    "mouse",
    "n / esc",
    "proc",
    "real",
    "runtimes",
    "tab",
    "temp",
    "thr",
    "threads",
    "virt",
    "vram",
    "zoom",
];

#[test]
fn ajuda_pt_br() {
    let mut st = filled();
    st.modal = view::Modal::Help { offset: 0, max: 0 };
    insta::assert_snapshot!(pt_br(st, 160, 40));
}

#[test]
fn melhorias_v13_barra_temp_divisor_vram_ram_do_jogo_e_cores_semanticas() {
    let mut st = filled();
    let mut t = Terminal::new(TestBackend::new(160, 48)).expect("terminal de teste");
    t.draw(|f| view::draw(f, &mut st)).expect("desenho");
    let out = t.backend().to_string();
    // Divisor horizontal da VRAM na caixa da GPU (espelhando "── memory").
    assert!(out.contains("── memory "), "{out}");
    assert!(out.contains("── vram "), "{out}");
    // RAM do jogo em foco aparece destacada na legenda da RAM.
    assert!(out.contains("■ game 6.0 GB"), "{out}");
    // Termômetros verticais de CPU (61° / 95°) e GPU (45° / 90°).
    assert!(out.contains(" 61°") && out.contains(" 95°"), "{out}");
    assert!(out.contains(" 45°") && out.contains(" 90°"), "{out}");
    // Bordas continuam intactas em vários tamanhos.
    for (w, h) in [(80, 24), (120, 30), (160, 48), (210, 52)] {
        bordas_intactas(&mut st, w, h);
    }
    // Cores semânticas: "sources: all OK" em `th().ok` e "none" do throttle em `th().ok`.
    let buf = t.backend().buffer();
    let th = super::theme::th();
    let has_colored = |needle: &str, color: ratatui::style::Color| -> bool {
        let chars: Vec<char> = needle.chars().collect();
        (0..48u16).any(|y| {
            (0..=160u16.saturating_sub(chars.len() as u16)).any(|x| {
                chars.iter().enumerate().all(|(k, c)| {
                    buf[(x + k as u16, y)].symbol() == c.to_string()
                        && buf[(x + k as u16, y)].fg == color
                })
            })
        })
    };
    assert!(
        has_colored("all OK", th.ok),
        "rodapé all OK sem cor th().ok"
    );
    assert!(
        has_colored("enabled", th.ok),
        "virt enabled sem cor th().ok"
    );
    assert!(has_colored("none", th.ok), "throttle none sem cor th().ok");
    // Jogo fechado (ocioso): aviso atualizado e RAM do jogo some da legenda.
    let mut idle = game();
    idle.game = neutral("no game in focus");
    st.push_fps(idle);
    st.push_fast(fast(121));
    let out = render(&mut st, 160, 48);
    assert!(out.contains("graphs scroll while idle · r resets"), "{out}");
    assert!(!out.contains("■ game 6.0G"), "{out}");
}

#[test]
fn bateria_aba_gpu_uma_e_throttle_diferenciado() {
    let mut st = filled();
    let mut fa = fast(5);
    fa.battery = Ok(Some(Battery {
        ac_online: false,
        percent: Some(74),
        charging: false,
        discharging: true,
        rate_w: Some(-15.4),
        remaining_secs: Some(2 * 3600 + 35 * 60),
    }));
    if let Ok(g) = &mut fa.gpus {
        g[0].power_is_apu = true;
        g[0].unified_video = true;
        g[0].dedicated = Ok((800 * MB, GB));
        g[0].shared = Ok((2 * GB, 7 * GB));
        g[0].other_engine = Ok(("Copy".into(), 4));
        g[0].other_engine_2 = Ok(("Compute 0".into(), 2));
        g[0].throttle = Ok(vec!["power cap", "current limit"]);
    }
    st.push_fast(fa);
    let mut sl = slow();
    sl.procs = Some(Arc::new(Ok(proc_list())));
    if let Ok(g) = &mut sl.gpus {
        g[0].procs = Some(Arc::new(Ok(gpu_list())));
    }
    st.push_slow(sl);

    // Aba Geral: badge de bateria no topo e throttle de APU (`power cap`) discreto (`th().label`),
    // sem falso alarme em `th().warn`.
    let mut t = Terminal::new(TestBackend::new(160, 48)).expect("terminal de teste");
    t.draw(|f| view::draw(f, &mut st)).expect("desenho");
    let out = t.backend().to_string();
    assert!(out.contains("BAT 74% -15.4W 2h35m"), "{out}");
    let buf = t.backend().buffer();
    let th = super::theme::th();
    let has_colored = |b: &ratatui::buffer::Buffer, needle: &str, color: ratatui::style::Color| {
        let chars: Vec<char> = needle.chars().collect();
        (0..48u16).any(|y| {
            (0..=160u16.saturating_sub(chars.len() as u16)).any(|x| {
                chars.iter().enumerate().all(|(k, c)| {
                    b[(x + k as u16, y)].symbol() == c.to_string()
                        && b[(x + k as u16, y)].fg == color
                })
            })
        })
    };
    assert!(
        has_colored(buf, "power cap", th.label),
        "power cap em APU deveria usar th().label"
    );

    // Throttle térmico (`HW thermal`) destaca em `th().high`.
    let mut fa_hot = fast(6);
    if let Ok(g) = &mut fa_hot.gpus {
        g[0].power_is_apu = true;
        g[0].throttle = Ok(vec!["power cap", "HW thermal"]);
    }
    st.push_fast(fa_hot);
    t.draw(|f| view::draw(f, &mut st)).expect("desenho hot");
    assert!(
        has_colored(t.backend().buffer(), "HW thermal", th.high),
        "HW thermal deveria usar th().high"
    );

    // Aba GPU em APU com vídeo unificado: barra unificada + coluna `Codec` sem `Enc`/`Dec`.
    let mut fa_uma = fast(7);
    fa_uma.battery = Ok(Some(Battery {
        ac_online: true,
        percent: Some(96),
        charging: false,
        discharging: false,
        rate_w: None,
        remaining_secs: None,
    }));
    if let Ok(g) = &mut fa_uma.gpus {
        g[0].power_is_apu = true;
        g[0].unified_video = true;
        g[0].dedicated = Ok((800 * MB, GB));
        g[0].shared = Ok((2 * GB, 7 * GB));
        g[0].other_engine = Ok(("Copy".into(), 4));
        g[0].other_engine_2 = Ok(("Compute 0".into(), 2));
    }
    st.push_fast(fa_uma);
    st.set_tab(view::Tab::Gpu);
    let mut sl_gpu = slow();
    sl_gpu.procs = Some(Arc::new(Ok(proc_list())));
    if let Ok(g) = &mut sl_gpu.gpus {
        g[0].procs = Some(Arc::new(Ok(gpu_list())));
    }
    st.push_slow(sl_gpu);
    let gpu_out = render(&mut st, 160, 48);
    assert!(gpu_out.contains("AC 96%"), "{gpu_out}");
    assert!(gpu_out.contains("fixed "), "{gpu_out}");
    assert!(gpu_out.contains("from RAM "), "{gpu_out}");
    assert!(gpu_out.contains("Codec"), "{gpu_out}");
    assert!(!gpu_out.contains(" Enc "), "{gpu_out}");
    assert!(!gpu_out.contains(" Dec "), "{gpu_out}");

    // Navegação por ←/→ na aba GPU pula a coluna oculta `Decode`.
    st.gpu_table.sort = view::gpu_tab::GpuCol::Encode;
    let _ = st.on_key(
        ratatui::crossterm::event::KeyEvent::from(ratatui::crossterm::event::KeyCode::Right),
        &[],
        false,
    );
    assert_eq!(st.gpu_table.sort, view::gpu_tab::GpuCol::Compute);
    let _ = st.on_key(
        ratatui::crossterm::event::KeyEvent::from(ratatui::crossterm::event::KeyCode::Left),
        &[],
        false,
    );
    assert_eq!(st.gpu_table.sort, view::gpu_tab::GpuCol::Encode);

    // Aba Sensores inclui o grupo Battery quando há bateria.
    st.set_tab(view::Tab::Sensors);
    let sens_out = render(&mut st, 160, 48);
    assert!(sens_out.contains("Battery"), "{sens_out}");
    assert!(sens_out.contains("96 %"), "{sens_out}");
}

#[test]
fn tema_mono_continua_monocromatico_exceto_falha() {
    let mono = super::theme::build("mono", &[]);
    for c in [
        mono.border,
        mono.title,
        mono.text,
        mono.label,
        mono.accent,
        mono.ok,
        mono.warn,
        mono.neutral,
        mono.selected,
        mono.dim,
        mono.ram_compressed,
    ] {
        let ratatui::style::Color::Rgb(r, g, b) = c else {
            panic!("esperava Rgb: {c:?}");
        };
        assert_eq!((r, g), (g, b), "cor não-cinza no tema mono: {c:?}");
    }
}

#[test]
fn engines_da_gpu_tem_altura_e_passo_identicos() {
    let mut st = filled();
    // Força 3D dominante para os 4 gráficos serem copy / encode / decode / mem act,
    // cobrindo todos os restos (0, 1, 2, 3) ao variar a altura do terminal.
    let mut f = fast(1);
    if let Ok(gpus) = &mut f.gpus {
        gpus[0].usage = Ok(80);
        gpus[0].encoder = Ok(0);
        gpus[0].decoder = Ok(0);
        gpus[0].mem_activity = Ok(1);
        gpus[0].other_engine = Ok(("Copy".into(), 0));
    }
    st.push_fast(f);
    for h in 44..=55u16 {
        let out = render(&mut st, 210, h);
        let lines: Vec<&str> = out.lines().collect();
        let row_of = |needle: &str| {
            lines
                .iter()
                .position(|l| l.contains(needle))
                .unwrap_or_else(|| panic!("{needle} ausente em 210x{h}:\n{out}"))
        };
        let y_copy = row_of("copy ");
        let y_enc = row_of("encode ");
        let y_dec = row_of("decode ");
        let y_mem = row_of("mem act ");
        let y_bot = row_of(" 45°");
        let step = y_enc - y_copy;
        assert!(step >= 2, "passo muito pequeno em 210x{h}: {step}");
        assert_eq!(y_dec - y_enc, step, "encode diferente em 210x{h}");
        assert_eq!(y_mem - y_dec, step, "decode diferente em 210x{h}");
        assert_eq!(
            y_bot - y_mem + 1,
            step,
            "mem act ({}) diferente dos demais ({step}) em 210x{h}",
            y_bot - y_mem + 1
        );
        bordas_intactas(&mut st, 210, h);
    }
}

#[test]
fn rede_upload_em_cima_e_download_embaixo() {
    let mut st = filled();
    let mut t = Terminal::new(TestBackend::new(210, 52)).expect("terminal de teste");
    t.draw(|f| view::draw(f, &mut st)).expect("desenho");
    let buf = t.backend().buffer();
    let th = super::theme::th();
    let is_braille = |s: &str| {
        s.chars()
            .next()
            .is_some_and(|c| ('\u{2801}'..='\u{28ff}').contains(&c))
    };
    // Na metade esquerda inferior (caixa `net`), pontos braille de upload (`net_send`) devem
    // ficar em linhas acima dos pontos de download (`net_recv`).
    let mut min_send_y = u16::MAX;
    let mut max_send_y = 0u16;
    let mut min_recv_y = u16::MAX;
    for y in 35..51u16 {
        for x in 1..70u16 {
            let cell = &buf[(x, y)];
            if !is_braille(cell.symbol()) {
                continue;
            }
            if cell.fg == th.net_send {
                min_send_y = min_send_y.min(y);
                max_send_y = max_send_y.max(y);
            } else if cell.fg == th.net_recv {
                min_recv_y = min_recv_y.min(y);
            }
        }
    }
    assert!(min_send_y < u16::MAX, "sem pontos de upload na rede");
    assert!(min_recv_y < u16::MAX, "sem pontos de download na rede");
    assert!(
        max_send_y < min_recv_y,
        "upload ({min_send_y}..={max_send_y}) deveria ficar acima do download ({min_recv_y})"
    );
}

#[test]
fn extremos_da_sessao_seguem_o_percurso_dos_sensores() {
    let st = tab_state(view::Tab::Sensors);
    for r in view::sensors_tab::sensor_rows(&st) {
        if let (Some(id), view::sensors_tab::SensorValue::Num(Ok(v), ..)) = (r.id, &r.value) {
            let mm = st
                .session_sensor(id)
                .unwrap_or_else(|| panic!("sensor ausente em session.sensors: {id:?}"));
            assert!(mm.0 <= *v && *v <= mm.1, "{id:?}: valor {v} fora de {mm:?}");
        }
    }
}

#[test]
fn walk_numeric_matches_the_sensor_rows_without_allocating() {
    use view::sensors_tab::{SensorValue, sensor_rows, walk_numeric};
    let st = tab_state(view::Tab::Sensors);
    let want: Vec<_> = sensor_rows(&st)
        .into_iter()
        .filter_map(|r| {
            let SensorValue::Num(m, _, _, limit) = &r.value else {
                return r.id.map(|id| (id, None, false));
            };
            r.id.map(|id| (id, m.as_ref().ok().copied(), limit.is_some()))
        })
        .collect();
    let mut got = Vec::new();
    walk_numeric(&st, true, &mut |n| got.push((n.id, n.now, n.is_temp)));
    assert!(
        got.iter()
            .any(|(id, ..)| matches!(id, view::sensors_tab::SensorId::Disk { .. }))
    );
    assert_eq!(got, want);

    let mut count = 0;
    let ((), n) = crate::alloc_count::allocations(|| walk_numeric(&st, true, &mut |_| count += 1));
    assert_eq!((n, count), (0, want.len()));

    // Missing readings (the cause has text) and a disk changed since its reading cost nothing
    // either.
    let mut st = tab_state(view::Tab::Sensors);
    let mut f = fast(1);
    if let Ok(g) = &mut f.gpus {
        g[0].temp = crate::model::fail(String::from("NVML: a cause with its own text"));
        g[0].power = Ok((40.0, 0.0));
    }
    if let Ok(d) = &mut f.disks {
        for d in d.iter_mut() {
            d.model = Ok("another disk".into());
        }
    }
    st.push_fast(f);
    let mut missing = 0;
    let ((), n) = crate::alloc_count::allocations(|| {
        walk_numeric(&st, true, &mut |n| missing += usize::from(n.now.is_none()));
    });
    assert_eq!(n, 0);
    assert!(missing > 2, "{missing}");
}

#[test]
fn sensores_gpu_por_indice_e_smart_mascarado_ao_trocar_disco() {
    let mut st = tab_state(view::Tab::Sensors);
    // GPU com `index = 5` (não-sequencial) ainda encontra seu `GpuSlow` por `index == 5`.
    let mut f = fast(1);
    if let Ok(gpus) = &mut f.gpus {
        gpus[0].index = 5;
    }
    let mut s = slow();
    if let Ok(gpus) = &mut s.gpus {
        gpus[0].index = 5;
        gpus[0].pcie_tx = Ok(123 * MB);
    }
    // Hot-swap no disco 7: modelo diferente mascara TANTO temperatura quanto SMART.
    if let Ok(temps) = &mut s.disk_temps {
        for t in temps.iter_mut().filter(|t| t.number == 7) {
            t.model = Some("Disco Antigo".into());
            t.health = Ok(true);
        }
    }
    st.push_fast(f);
    st.push_slow(s);
    let out = render(&mut st, 200, 50);
    assert!(out.contains("GPU 5"), "{out}");
    assert!(out.contains("PCIe TX"), "{out}");
    assert!(!out.contains("FAILURE PREDICTED"), "{out}");
    assert!(
        out.contains("disk changed: waiting for a new reading"),
        "{out}"
    );
}

#[test]
fn alias_de_rede_nao_e_traduzido_em_pt_br() {
    let mut st = filled();
    let mut f = fast(10);
    if let Ok(nics) = &mut f.nics {
        nics[1].alias = "game".into();
        nics[1].description = "net adapter".into();
    }
    st.push_fast(f);
    let out = pt_br(st, 160, 48);
    assert!(out.contains("game  net adapter"), "{out}");
}

#[test]
fn discos_80x24_nao_corta_falha_de_temperatura() {
    let mut st = filled();
    if let Some(s) = &mut st.slow
        && let Ok(list) = &mut std::sync::Arc::make_mut(s).disk_temps
    {
        for t in list.iter_mut().filter(|t| t.number == 7) {
            t.celsius = fail("SMART error");
        }
    }
    // Com zoom ou sem notas de sobra: na linha do disco C: o "! failed" cabe inteiro em 80 cols.
    st.set_zoom(Some(view::Zoom::Disks));
    let out = render(&mut st, 80, 24);
    assert!(out.contains("! failed"), "{out}");
    bordas_intactas(&mut st, 80, 24);
}

#[test]
fn memoria_comprimida_hardware_paging_e_alerta_bad_pages() {
    let mut st = filled();
    let out = render(&mut st, 160, 48);
    assert!(out.contains("■ compressed 1.8 GB (5.4 GB raw)"), "{out}");
    assert!(out.contains("DDR4 · 3600 MT/s · 4/4 DIMM"), "{out}");
    assert!(!out.contains("hw res"), "{out}");
    assert!(out.contains("boot peak 48.0 GB"), "{out}");
    assert!(out.contains("paging in 0/s  out 0/s"), "{out}");
    assert!(!out.contains("bad RAM pages"), "{out}");

    // Alerta silencioso só aparece quando há páginas defeituosas (> 0).
    let mut f = fast(1);
    if let Ok(m) = &mut f.memory {
        m.bad_pages = Ok(3);
        m.paging = Ok((420.0, 12.0));
    }
    st.push_fast(f);
    let out = render(&mut st, 160, 48);
    assert!(out.contains("! bad RAM pages: 3 (hardware fault)"), "{out}");
    assert!(out.contains("paging in 420/s  out 12/s"), "{out}");
    bordas_intactas(&mut st, 160, 48);
}

#[test]
fn ocultar_caixa_de_fps_e_frametime() {
    let mut st = filled();
    // Com falha do RTSS, ocultar o jogo também oculta a contagem da falha no rodapé.
    st.push_fps(Fps {
        rtss: fail("RTSS not running"),
        pipe: Ok((8, 0)),
        etw: Ok("DXGI + Reflex markers"),
        game: fail("RTSS not running"),
        hooked: vec![],
    });
    assert!(render(&mut st, 160, 48).contains("! 1 source failing"));
    st.toggle_game();
    for (w, h) in [(80, 24), (120, 30), (160, 48), (210, 52)] {
        let out = render(&mut st, w, h);
        assert!(!out.contains("game ·"), "{w}x{h}:\n{out}");
        assert!(!out.contains("FPS "), "{w}x{h}:\n{out}");
        assert!(!out.contains("1% low"), "{w}x{h}:\n{out}");
        assert!(out.contains("all OK"), "{w}x{h}:\n{out}");
        bordas_intactas(&mut st, w, h);
    }
    let out = render(&mut st, 210, 52);
    assert!(out.contains("f show fps"), "{out}");
    let out_pt = pt_br(st, 210, 52);
    assert!(out_pt.contains("f mostrar fps"), "{out_pt}");
}

#[test]
fn tema_mono_usa_trilha_distinta_e_selecao_invertida() {
    use ratatui::style::Modifier;
    use ratatui::widgets::Widget;

    let prev = super::theme::th();
    super::theme::set(super::theme::build_with_no_color("default", &[], true));
    // Medidor pela metade em modo mono: preenchido (`⣿`) difere da trilha apagada (`⣀`).
    let area = ratatui::layout::Rect::new(0, 0, 4, 1);
    let mut buf = ratatui::buffer::Buffer::empty(area);
    super::widgets::Meter { value: 0.5 }.render(area, &mut buf);
    assert_eq!(buf[(0, 0)].symbol(), "⣿");
    assert_eq!(buf[(3, 0)].symbol(), "⣀");

    // Na aba Processos sob tema mono, a linha selecionada recebe REVERSED (não colide com BOLD).
    let mut st = tab_state(view::Tab::Processes);
    let mut t = Terminal::new(TestBackend::new(120, 20)).expect("terminal de teste");
    t.draw(|f| view::draw(f, &mut st)).expect("desenho");
    let b = t.backend().buffer();
    let has_reversed = (0..20)
        .flat_map(|y| (0..120).map(move |x| &b[(x, y)]))
        .any(|c| c.modifier.contains(Modifier::REVERSED));
    super::theme::set(prev);
    assert!(
        has_reversed,
        "seleção em mono deveria usar Modifier::REVERSED"
    );
}

#[test]
fn nomes_cjk_e_combining_nao_quebram_bordas() {
    let mut st = tab_state(view::Tab::Processes);
    if let Some(Ok(list)) = st.procs.as_mut().map(Arc::make_mut) {
        list[0].name = "游戏测试_café\u{0301}_日本語プロセス.exe".into();
    }
    bordas_intactas(&mut st, 80, 24);
    st.modal = view::Modal::ConfirmEnd {
        pid: 42,
        name: "游戏测试_muito_longo_para_caber_em_uma_unica_linha_no_modal_de_confirmacao.exe"
            .into(),
        create: 1,
    };
    let out = render(&mut st, 60, 14);
    assert!(out.contains("(PID 42)"), "{out}");
    assert!(out.contains("╭ end process "), "{out}");
    assert!(out.contains("y end process"), "{out}");
}

#[test]
fn piso_80x24_nao_corta_percentual_de_vram() {
    let mut st = filled();
    let out = render(&mut st, 80, 24);
    assert!(
        out.contains("(69%)"),
        "percentual de VRAM cortado em 80x24:\n{out}"
    );
    bordas_intactas(&mut st, 80, 24);
}

#[test]
fn pt_br_preserva_nomes_com_palavras_de_traducao() {
    let mut st = tab_state(view::Tab::Overview);
    if let Some(f) = st.fast.as_mut().map(std::sync::Arc::make_mut) {
        if let Ok(cpu) = &mut f.cpu {
            cpu.name = Ok("free used CPU".into());
        }
        if let Ok(gs) = &mut f.gpus {
            gs[0].name = Ok("none enabled GPU".into());
        }
        if let Ok(ns) = &mut f.nics {
            ns[0].alias = "free used NIC".into();
        }
        if let Ok(ds) = &mut f.disks {
            ds[0].model = Ok("used SSD free".into());
        }
    }
    if let Some(fps) = st.fps.as_mut().map(std::sync::Arc::make_mut)
        && let Ok(g) = &mut fps.game
    {
        g.name = "none free game".into();
    }
    let _lang = LangGuard::set(crate::i18n::Lang::PtBr);
    let out = render(&mut st, 160, 48);
    assert!(out.contains("cpu · free used CPU"), "{out}");
    assert!(out.contains("gpu · none enabled GPU"), "{out}");
    assert!(out.contains("free used NIC"), "{out}");
    assert!(out.contains("used SSD free"), "{out}");
    assert!(out.contains("jogo · none free game"), "{out}");
    assert!(out.contains("ativada"), "enum virt não traduzido:\n{out}");

    let mut st_procs = tab_state(view::Tab::Processes);
    if let Some(Ok(list)) = st_procs.procs.as_mut().map(Arc::make_mut) {
        list[0].name = "free_used_none.exe".into();
    }
    let out_procs = render(&mut st_procs, 120, 24);
    assert!(out_procs.contains("free_used_none.exe"), "{out_procs}");

    st.set_tab(view::Tab::Sensors);
    let out_sens = render(&mut st, 120, 48);
    assert!(out_sens.contains("Disco 0 used SSD free"), "{out_sens}");
    assert!(out_sens.contains("none enabled GPU"), "{out_sens}");
    assert!(out_sens.contains("Temperatura"), "{out_sens}");
}

#[test]
fn membros_do_pool_ficam_logo_abaixo_do_disco_virtual_antes_dos_pendrives() {
    let mut st = State::new(1000);
    let mut f = fast(1);
    f.disks = Ok(vec![
        disk(0, "Netac SSD", &["E:"], Bus::Sata, true, false),
        disk(1, "Pool HDD 1", &[], Bus::Sata, false, true),
        disk(2, "Pool HDD 2", &[], Bus::Sata, false, true),
        disk(7, "NVMe OS", &["C:"], Bus::Nvme, true, false),
        disk(8, "Storage Space", &["F:"], Bus::Spaces, false, false),
        disk(9, "SMI USB", &["G:"], Bus::Usb, false, false),
        disk(10, "Kingston USB", &[], Bus::Usb, false, false),
        disk(11, "SanDisk USB", &[], Bus::Usb, false, false),
    ]);
    st.push_fast(f);
    st.prefs.fold_pool = crate::config::FoldPool::Expand;
    let out = render(&mut st, 160, 60);
    let pos = |needle: &str| {
        out.find(needle)
            .unwrap_or_else(|| panic!("{needle} ausente:\n{out}"))
    };
    let f_pos = pos("F: Storage Space");
    let d1_pos = pos("├─ d1 Pool HDD 1");
    let d2_pos = pos("╰─ d2 Pool HDD 2");
    let g_pos = pos("G: SMI USB");
    let d10_pos = pos("d10 Kingston USB");
    let d11_pos = pos("d11 SanDisk USB");
    assert!(
        f_pos < d1_pos && d1_pos < d2_pos,
        "membros fora de ordem:\n{out}"
    );
    assert!(
        d2_pos < g_pos && g_pos < d10_pos && d10_pos < d11_pos,
        "pendrives antes dos membros:\n{out}"
    );
}

/// Two pools: each virtual disk has its own members and its own count when folded. A member
/// whose pool is not known is not drawn under a virtual disk.
#[test]
fn each_storage_space_lists_its_own_members() {
    let mut st = State::new(1000);
    let mut f = fast(1);
    let disks = vec![
        disk(1, "Member 1", &[], Bus::Sata, false, true),
        disk(2, "Member 2", &[], Bus::Sata, false, true),
        disk(3, "Member 3", &[], Bus::Sata, false, true),
        disk(4, "Member 4", &[], Bus::Sata, false, true),
        disk(9, "Space", &["F:"], Bus::Spaces, false, false),
        disk(10, "Space", &["G:"], Bus::Spaces, false, false),
    ];
    let mut s = slow();
    s.disk_temps = Ok(disks
        .iter()
        .map(|d| crate::model::DiskTemp {
            number: d.number,
            model: d.model.clone().ok(),
            celsius: Ok(40),
            source: "",
            health: Ok(false),
            space: match d.number {
                1 | 4 => Some(Ok(9)),
                2 => Some(Ok(10)),
                3 => Some(crate::model::fail("no Storage Spaces header")),
                _ => None,
            },
        })
        .collect());
    f.disks = Ok(disks);
    st.push_fast(f);
    st.push_slow(s);
    st.prefs.fold_pool = crate::config::FoldPool::Expand;
    let out = render(&mut st, 160, 60);
    let mut rest = out.as_str();
    for row in [
        "F: Space",
        "├─ d1 Member 1",
        "╰─ d4 Member 4",
        "G: Space",
        "╰─ d2 Member 2",
        "d3 Member 3",
        "d3 pool: no Storage Spaces header",
    ] {
        let at = rest
            .find(row)
            .unwrap_or_else(|| panic!("{row} missing or out of order:\n{out}"));
        rest = &rest[at + row.len()..];
    }
    assert!(!out.contains("─ d3 Member 3"), "{out}");

    st.prefs.fold_pool = crate::config::FoldPool::Fold;
    let out = render(&mut st, 160, 60);
    assert!(out.contains("F: Space (2 members)"), "{out}");
    assert!(out.contains("G: Space (1 members)"), "{out}");
    assert!(!out.contains("d1 Member 1"), "{out}");
}

/// Options menu snapshot (en-US, pt-BR, and narrow 80x24 floor) plus clickable hitboxes.
#[test]
fn options_menu_renders_and_records_hitboxes() {
    let mut st = filled();
    st.prefs.theme = "default".into();
    st.modal = view::Modal::Options(view::OptionsUi::default());
    let en = render(&mut st, 120, 30);
    assert!(st.hits.options_btn.is_some(), "tab bar button missing");
    assert!(matches!(
        &st.hits.modal,
        Some(view::ModalHit::Options { sections, items }) if sections.len() == 5 && items.len() == 7
    ));
    insta::assert_snapshot!("options_menu", en);

    let mut st_pt = filled();
    st_pt.prefs.theme = "default".into();
    st_pt.prefs.language = crate::i18n::Lang::PtBr;
    st_pt.modal = view::Modal::Options(view::OptionsUi::default());
    insta::assert_snapshot!("options_menu_pt_br", pt_br(st_pt, 120, 30));

    let mut st_narrow = filled();
    st_narrow.prefs.theme = "default".into();
    st_narrow.modal = view::Modal::Options(view::OptionsUi {
        section: view::OptionsSection::UpdatesDebug,
        focus: view::OptionsFocus::Items,
        row: 2,
    });
    let narrow = render(&mut st_narrow, 80, 24);
    assert!(narrow.contains("Open config folder"), "{narrow}");
    assert!(
        st_narrow.hits.options_btn.is_some(),
        "button missing at 80x24"
    );
}

/// Processes tab with the Process Detail modal open on a fixed process (snapshots, screenshots).
fn sample_detail_state() -> State {
    let mut st = tab_state(view::Tab::Processes);
    let p = proc(9120, "firefox.exe", 12.4, 1450);
    let mut ui = view::ProcDetailUi::new(p, Some("explorer.exe".into()));
    ui.path = view::DetailPath::Ready(Ok(r"C:\Program Files\Mozilla Firefox\firefox.exe".into()));
    ui.conns = view::DetailConns::Ready(Ok(vec![
        crate::collect::proc_net::ProcConn {
            proto: crate::collect::proc_net::ConnProto::Tcp4,
            local_addr: std::net::IpAddr::V4(std::net::Ipv4Addr::new(192, 168, 1, 10)),
            local_port: 54120,
            remote_addr: Some(std::net::IpAddr::V4(std::net::Ipv4Addr::new(
                140, 82, 113, 4,
            ))),
            remote_port: 443,
            state: Some("ESTABLISHED"),
        },
        crate::collect::proc_net::ProcConn {
            proto: crate::collect::proc_net::ConnProto::Tcp4,
            local_addr: std::net::IpAddr::V4(std::net::Ipv4Addr::UNSPECIFIED),
            local_port: 8080,
            remote_addr: None,
            remote_port: 0,
            state: Some("LISTEN"),
        },
        crate::collect::proc_net::ProcConn {
            proto: crate::collect::proc_net::ConnProto::Udp4,
            local_addr: std::net::IpAddr::V4(std::net::Ipv4Addr::UNSPECIFIED),
            local_port: 5353,
            remote_addr: None,
            remote_port: 0,
            state: None,
        },
    ]));
    ui.started_at = Some("2026-12-12 09:14".into());
    ui.elapsed_secs = Some(3 * 3600 + 12 * 60);
    ui.cpu_hist = history(&[3.0, 6.0, 12.4, 9.0, 14.0]);
    ui.mem_hist = history(&[(1300 * MB) as f64, (1380 * MB) as f64, (1450 * MB) as f64]);
    st.proc_detail = Some(Box::new(ui));
    st
}

/// Docked Process Detail drawer snapshot (en-US and pt-BR) and clickable [× close]/[o]/[c] hitboxes.
#[test]
fn proc_detail_modal_renders_and_records_hitboxes() {
    let make_detail = sample_detail_state;

    let mut st_en = make_detail();
    let mut term = Terminal::new(TestBackend::new(120, 30)).expect("test terminal");
    term.draw(|f| view::draw(f, &mut st_en)).expect("draw");
    let en = term.backend().to_string();
    let hit = st_en.hits.proc_detail.clone().expect("proc_detail hitbox");
    assert!(hit.close_btn.is_some() && hit.open_btn.is_some() && hit.cmd_btn.is_some());
    let close = hit.close_btn.unwrap();
    let close_slice: String = (close.x..close.x + close.width)
        .map(|x| term.backend().buffer()[(x, close.y)].symbol())
        .collect();
    assert_eq!(close_slice, "[× close]");
    // Clicking `[× close]` closes the drawer cleanly.
    let (dirty, _) = st_en.on_mouse(
        ratatui::crossterm::event::MouseEvent {
            kind: ratatui::crossterm::event::MouseEventKind::Down(
                ratatui::crossterm::event::MouseButton::Left,
            ),
            column: close.x + 1,
            row: close.y,
            modifiers: ratatui::crossterm::event::KeyModifiers::NONE,
        },
        &[],
    );
    assert!(dirty && st_en.proc_detail.is_none());
    insta::assert_snapshot!("proc_detail", en);

    let st_pt = make_detail();
    insta::assert_snapshot!("proc_detail_pt_br", pt_br(st_pt, 120, 30));

    // Enabling proc_conns_col displays the sortable Conns column on Processes tab.
    let mut st_conns = tab_state(view::Tab::Processes);
    st_conns.prefs.proc_conns_col = true;
    let out = render(&mut st_conns, 160, 16);
    assert!(out.contains("Conns"), "missing Conns header:\n{out}");
}

/// GPU tab with the docked GPU Process Detail drawer open on a fixed process.
fn sample_gpu_detail_state() -> State {
    let mut st = tab_state(view::Tab::Gpu);
    let gp = gpu_list()
        .into_iter()
        .find(|p| p.pid == 4242)
        .expect("deadlock gpu proc");
    let p = proc(4242, "deadlock.exe", 31.2, 6100);
    let mut ui = view::GpuDetailUi::new(gp, Some(p), "game", Some(16 * GB));
    ui.path = view::DetailPath::Ready(Ok(
        r"D:\SteamLibrary\steamapps\common\Deadlock\game\bin\win64\deadlock.exe".into(),
    ));
    ui.gpu_hist = history(&[42.0, 68.0, 88.0, 94.2, 92.5]);
    ui.vram_hist = history(&[(5800 * MB) as f64, (6500 * MB) as f64, (7168 * MB) as f64]);
    st.gpu_detail = Some(Box::new(ui));
    st
}

/// Docked GPU Process Detail drawer snapshot (en-US and pt-BR) and clickable hitboxes.
#[test]
fn gpu_detail_drawer_renders_and_records_hitboxes() {
    let mut st_en = sample_gpu_detail_state();
    let mut term = Terminal::new(TestBackend::new(120, 30)).expect("test terminal");
    term.draw(|f| view::draw(f, &mut st_en)).expect("draw");
    let en = term.backend().to_string();
    let hit = st_en.hits.gpu_detail.clone().expect("gpu_detail hitbox");
    assert!(hit.close_btn.is_some() && hit.open_btn.is_some() && hit.runtimes_btn.is_some());
    let close = hit.close_btn.unwrap();
    let close_slice: String = (close.x..close.x + close.width)
        .map(|x| term.backend().buffer()[(x, close.y)].symbol())
        .collect();
    assert_eq!(close_slice, "[× close]");
    let (dirty, _) = st_en.on_mouse(
        ratatui::crossterm::event::MouseEvent {
            kind: ratatui::crossterm::event::MouseEventKind::Down(
                ratatui::crossterm::event::MouseButton::Left,
            ),
            column: close.x + 1,
            row: close.y,
            modifiers: ratatui::crossterm::event::KeyModifiers::NONE,
        },
        &[],
    );
    assert!(dirty && st_en.gpu_detail.is_none());
    insta::assert_snapshot!("gpu_detail", en);

    let st_pt = sample_gpu_detail_state();
    insta::assert_snapshot!("gpu_detail_pt_br", pt_br(st_pt, 120, 30));
}

/// The Name column keeps the file name and the `Path` column (on by default, last, taking the
/// spare width) shows where the executable lives; it is the first column dropped on a narrow
/// screen and `proc_path_col = false` hides it.
#[test]
fn path_column_shows_executable_path_and_name_stays_short() {
    let mut st = tab_state(view::Tab::Processes);
    assert!(st.prefs.proc_path_col, "on by default");
    let wide = render(&mut st, 230, 16);
    insta::assert_snapshot!("processes_path_column", wide);
    assert!(wide.contains("Path"), "{wide}");
    assert!(
        wide.contains(r"C:\Program Files\Mozilla Firefox\firefox.exe"),
        "{wide}"
    );
    let firefox = wide
        .lines()
        .find(|l| l.contains("9120"))
        .expect("firefox row");
    assert!(firefox.contains(" firefox.exe "), "{firefox}");

    let narrow = render(&mut st, 140, 16);
    assert!(
        !narrow.contains("Mozilla Firefox"),
        "dropped first:\n{narrow}"
    );

    st.prefs.proc_path_col = false;
    let off = render(&mut st, 230, 16);
    assert!(!off.contains("Mozilla Firefox"), "{off}");

    let mut st_pt = tab_state(view::Tab::Processes);
    st_pt.prefs.language = crate::i18n::Lang::PtBr;
    let pt = pt_br(st_pt, 230, 16);
    assert!(pt.contains("Caminho"), "{pt}");
}

/// The class 148 process list (user, disk, path) is asked for only when something on screen
/// shows it: the Processes tab, or the GPU tab with its `Path` column or detail drawer.
#[test]
fn full_process_info_only_when_shown() {
    let mut st = tab_state(view::Tab::Processes);
    assert!(st.view().full_procs);
    st.prefs.proc_path_col = false;
    assert!(
        st.view().full_procs,
        "Processes tab always (user, disk, detail)"
    );
    st.set_tab(view::Tab::Gpu);
    assert!(
        !st.view().full_procs,
        "GPU tab without Path column: class 5"
    );
    st.prefs.proc_path_col = true;
    assert!(st.view().full_procs);
    st.set_tab(view::Tab::Overview);
    assert!(!st.view().full_procs);
}

/// Lists that cannot change on screen are not collected: paused (the key asks the engine for
/// it) or minimized, unless a detail panel is recording its graphs.
#[test]
fn unseen_lists_are_not_collected() {
    use ratatui::crossterm::event::KeyCode;
    let none = crate::model::View::default();
    let mut st = tab_state(view::Tab::Processes);
    let shown = st.view();
    assert_ne!(shown, none);
    let (_, eff) = st.on_key(KeyCode::Char('p').into(), &[], false);
    assert_eq!(eff, vec![view::Effect::SetView(none)]);
    let (_, eff) = st.on_key(KeyCode::Char('p').into(), &[], false);
    assert_eq!(eff, vec![view::Effect::SetView(shown)]);

    st.minimized = true;
    assert_eq!(st.view(), none);
    st.minimized = false;
    let _ = st.on_key(KeyCode::Enter.into(), &[], false);
    assert!(st.proc_detail.is_some());
    st.minimized = true;
    assert_eq!(st.view(), shown, "the detail graphs keep their history");
}

/// The socket tables are read only while the `Conns` column is on screen, and a table that
/// cannot be read shows up as a failure instead of a count of 0.
#[test]
fn conns_column_drives_collection_and_shows_table_failure() {
    let mut st = tab_state(view::Tab::Processes);
    assert!(!st.view().conns, "column off by default: no socket tables");
    st.prefs.proc_conns_col = true;
    assert!(st.view().conns);
    st.set_tab(view::Tab::Gpu);
    assert!(!st.view().conns, "GPU tab never shows the column");
    st.set_tab(view::Tab::Processes);

    // `proc_conns_col` edited in config.toml reaches the engine through `SetView`.
    let cfg = crate::config::Config {
        prefs: crate::config::Prefs {
            proc_conns_col: true,
            ..Default::default()
        },
        ..Default::default()
    };
    let eff = st.apply_config(&cfg, &[], false);
    assert!(
        eff.contains(&view::Effect::SetView(crate::model::View {
            procs: true,
            gpu: false,
            conns: true,
            net: true,
            full_procs: true,
        })),
        "{eff:?}"
    );

    let mut s = slow();
    s.procs = Some(Arc::new(Ok(proc_list())));
    s.proc_conns = Some(crate::model::fail("GetExtendedTcpTable(2): error 87"));
    let before = view::failing_sources(&st);
    st.push_slow(s);
    assert_eq!(view::failing_sources(&st), before + 1, "footer count");
    st.prefs.proc_conns_col = false;
    assert_eq!(view::failing_sources(&st), before, "hidden column");
    st.prefs.proc_conns_col = true;
    let list = st.procs.take();
    assert_eq!(
        view::failing_sources(&st),
        before,
        "table not on screen yet"
    );
    st.procs = list;
    let out = render(&mut st, 160, 16);
    assert!(
        out.contains("connections: GetExtendedTcpTable(2): error 87"),
        "{out}"
    );
    assert!(out.contains("fail"), "{out}");
    let pt = pt_br(st, 160, 16);
    assert!(
        pt.contains("conexões: GetExtendedTcpTable(2): error 87"),
        "{pt}"
    );
    assert!(pt.contains("falha"), "{pt}");
}

/// The network columns (on by default) follow the network unit, sort like the others, start the
/// ETW session only on the Processes tab, and show a session failure with its cause.
#[test]
fn network_columns_drive_collection_and_show_failure() {
    let mut st = tab_state(view::Tab::Processes);
    assert!(st.view().net, "on by default");
    st.set_tab(view::Tab::Gpu);
    assert!(!st.view().net, "GPU tab: no network session");
    st.set_tab(view::Tab::Overview);
    assert!(!st.view().net);
    let mut st = tab_state(view::Tab::Processes);

    // PID 4242: 7 x 52 kB/s in, 2 x 7 kB/s out (fixture).
    let row = |out: &str| {
        out.lines()
            .find(|l| l.contains("4242"))
            .expect("game row")
            .to_string()
    };
    st.prefs.net_bytes = false;
    let out = render(&mut st, 160, 16);
    assert!(out.contains("Net in") && out.contains("Net out"), "{out}");
    assert!(
        row(&out).contains("2.9 Mbps") && row(&out).contains("112.0 Kbps"),
        "{out}"
    );
    st.prefs.net_bytes = true;
    let out = render(&mut st, 160, 16);
    assert!(
        row(&out).contains("355.5 KB/s") && row(&out).contains("13.7 KB/s"),
        "{out}"
    );

    // Sorting by received bytes puts the busiest process first.
    st.proc_table.sort = view::ProcCol::NetIn;
    let out = render(&mut st, 160, 16);
    let best = proc_list()
        .into_iter()
        .max_by(|a, b| {
            let rx = |p: &crate::model::Proc| p.net.map_or(0.0, |n| n.0);
            rx(a).total_cmp(&rx(b)).then(b.pid.cmp(&a.pid))
        })
        .expect("process");
    let first = out
        .lines()
        .skip_while(|l| !l.contains("Net in"))
        .nth(1)
        .expect("first row");
    assert!(first.contains(&best.pid.to_string()), "{best:?}\n{out}");

    let mut s = slow();
    s.procs = Some(Arc::new(Ok(proc_list())));
    s.proc_net = Some(crate::model::fail("StartTrace: denied"));
    let before = view::failing_sources(&st);
    st.push_slow(s);
    assert_eq!(view::failing_sources(&st), before + 1, "footer count");
    let out = render(&mut st, 160, 16);
    assert!(out.contains("network: StartTrace: denied"), "{out}");
    assert!(row(&out).contains("fail"), "{out}");

    st.prefs.proc_net_cols = false;
    assert!(!st.view().net, "hidden columns: no session");
    let out = render(&mut st, 160, 16);
    assert!(
        !out.contains("Net in") && !out.contains("StartTrace"),
        "{out}"
    );
}

/// Hiding the column the Processes table is sorted by (in Options or in `config.toml`) goes back
/// to the default order: an order without a header looked like no order at all.
#[test]
fn hiding_the_sorted_column_goes_back_to_the_default_order() {
    use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    let key = |c| KeyEvent::new(c, KeyModifiers::NONE);
    let mut st = tab_state(view::Tab::Processes);
    st.proc_table.sort = view::ProcCol::Path;
    st.proc_table.reverse = true;
    // Any other key keeps the order.
    let _ = st.on_key(key(KeyCode::Down), &[], false);
    assert_eq!(st.proc_table.sort, view::ProcCol::Path);
    // Options > Processes > the last column.
    let _ = st.on_key(key(KeyCode::F(2)), &[], false);
    let _ = st.on_key(key(KeyCode::Char('3')), &[], false);
    while st.prefs.proc_path_col {
        let _ = st.on_key(key(KeyCode::Enter), &[], false);
        let _ = st.on_key(key(KeyCode::Down), &[], false);
    }
    assert_eq!(st.proc_table.sort, view::ProcCol::Cpu);
    assert!(!st.proc_table.reverse);

    st.proc_table.sort = view::ProcCol::NetIn;
    let cfg = crate::config::Config {
        prefs: crate::config::Prefs {
            proc_net_cols: false,
            ..Default::default()
        },
        ..Default::default()
    };
    let _ = st.apply_config(&cfg, &[], false);
    assert_eq!(st.proc_table.sort, view::ProcCol::Cpu);
}

#[test]
fn graph_window_cycle_and_thermal_margin_render() {
    use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    let mut st = tab_state(view::Tab::Overview);
    assert_eq!(st.prefs.graph_window, crate::config::GraphWindow::Auto);
    let key_w = KeyEvent::new(KeyCode::Char('w'), KeyModifiers::NONE);

    // Cycle Auto -> 1m -> 5m -> 15m -> Auto, each emitting SaveConfig.
    let (_, eff) = st.on_key(key_w, &[], false);
    assert_eq!(st.prefs.graph_window, crate::config::GraphWindow::Min1);
    assert!(eff.contains(&view::Effect::SaveConfig));

    let (_, eff) = st.on_key(key_w, &[], false);
    assert_eq!(st.prefs.graph_window, crate::config::GraphWindow::Min5);
    assert!(eff.contains(&view::Effect::SaveConfig));

    let out = render(&mut st, 140, 36);
    assert!(out.contains("5 min"), "missing 5 min window badge:\n{out}");
    assert!(
        out.contains("(margin 43 °C)"),
        "missing NVIDIA thermal margin:\n{out}"
    );

    let out_pt = pt_br(st, 140, 36);
    assert!(
        out_pt.contains("5 min"),
        "missing 5 min window badge in pt-BR:\n{out_pt}"
    );
    assert!(
        out_pt.contains("(margem 43 °C)"),
        "missing pt-BR thermal margin:\n{out_pt}"
    );
}

fn sample_events_state() -> State {
    sample_events_state_with_game("deadlock.exe")
}

/// Events tab after one collection that triggers every category; `game` names the running game.
fn sample_events_state_with_game(game_name: &str) -> State {
    let mut st = State::new(1000);
    st.tab = view::Tab::Events;
    st.clock = "21:14:02".into();
    let mut f = fast(0);
    if let Ok(disks) = &mut f.disks {
        disks[0].letters = vec!["E:".into()];
        disks[0].free = Ok((45 * GB, 1000 * GB));
    }
    if let Ok(cs) = &mut f.cpu_sensors {
        cs.tctl = Ok(91.4);
    }
    if let Ok(gpus) = &mut f.gpus {
        gpus[0].throttle = Ok(vec!["power cap"]);
        gpus[0].power = Ok((286.0, 300.0));
        gpus[0].temp = Ok(86);
    }
    let mut g = game();
    if let Ok(gm) = &mut g.game {
        gm.name = game_name.into();
    }
    st.push_fps(g);
    st.push_fast(f);
    let mut s = slow();
    if let Ok(temps) = &mut s.disk_temps {
        temps[0].health = Ok(true);
    }
    st.push_slow(s);
    st
}

#[test]
fn events_tab_renders_filters_and_clears() {
    use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    let mut st_en = sample_events_state();
    let en = render(&mut st_en, 120, 22);
    insta::assert_snapshot!("events_tab", en);

    let st_pt = sample_events_state();
    insta::assert_snapshot!("events_tab_pt_br", pt_br(st_pt, 120, 22));

    // Category filter with Right cycles All -> GPU -> CPU -> Game -> Disk -> All.
    let mut st = sample_events_state();
    let right = KeyEvent::new(KeyCode::Right, KeyModifiers::NONE);
    let _ = st.on_key(right, &[], false);
    assert_eq!(st.events_filter, view::EventFilter::Gpu);
    let gpu_only = render(&mut st, 120, 22);
    assert!(gpu_only.contains("power cap"), "{gpu_only}");
    assert!(!gpu_only.contains("SMART predicts failure"), "{gpu_only}");

    // `c` clears the recorded events cleanly.
    let _ = st.on_key(
        KeyEvent::new(KeyCode::Char('c'), KeyModifiers::NONE),
        &[],
        false,
    );
    assert!(st.events.is_empty());
    let cleared = render(&mut st, 120, 22);
    assert!(cleared.contains("No events recorded yet"), "{cleared}");
}

#[test]
fn game_box_shows_cpu_busy_wait_and_approx_latency() {
    let mut st = filled();
    let mut g = game();
    if let Ok(gm) = &mut g.game {
        gm.source = crate::model::FrameSource::Etw;
        gm.cpu_time = Some((4.8, 2.16));
        gm.render_latency_ms = Some(12.4);
    }
    st.push_fps(g);
    let en = render(&mut st, 160, 48);
    assert!(
        en.contains("CPU busy 4.80 ms / wait 2.16 ms"),
        "missing CPU busy/wait:\n{en}"
    );
    assert!(
        en.contains("render lat ~12.4 ms (approx.)"),
        "missing approx render latency:\n{en}"
    );
    let pt = pt_br(st, 160, 48);
    assert!(
        pt.contains("CPU ocupada 4,80 ms / espera 2,16 ms"),
        "missing pt-BR CPU busy/wait:\n{pt}"
    );
    assert!(
        pt.contains("lat. render ~12,4 ms (aprox.)"),
        "missing pt-BR approx render latency:\n{pt}"
    );
}

/// As duas threads refazem as listas cada uma no seu tempo: a junção é sempre pelo `index` da
/// GPU e pelo número + modelo do disco, em todos os consumidores (caixa da GPU, aba GPU,
/// sensores e rodapé).
#[test]
fn juncao_rapida_lenta_por_indice_e_modelo() {
    let mut st = tab_state(view::Tab::Gpu);
    let mut f = fast(1);
    if let Ok(gpus) = &mut f.gpus {
        let mut second = gpus[0].clone();
        second.index = 1;
        gpus.push(second);
    }
    let mut s = slow();
    if let Ok(gpus) = &mut s.gpus {
        // Lista lenta em outra ordem: a GPU 1 vem primeiro e com outro PCIe.
        let mut first = gpus[0].clone();
        first.index = 1;
        first.pcie_tx = Ok(7 * MB);
        first.vram = fail("só da GPU 1");
        gpus.insert(0, first);
    }
    // Disco 0 trocado (outro modelo no mesmo número) e um disco 9 que a rápida não tem.
    if let Ok(temps) = &mut s.disk_temps {
        for t in temps.iter_mut().filter(|t| t.number == 0) {
            t.model = Some("Disco Antigo".into());
            t.celsius = fail("do disco antigo");
        }
        let mut gone = temps[0].clone();
        gone.number = 9;
        gone.celsius = fail("disco removido");
        temps.push(gone);
    }
    st.push_fast(f);
    st.push_slow(s);
    // GPU 0 exibida: nem a caixa nem o rodapé pegam a GPU 1 que veio primeiro na lenta.
    let list = st
        .slow
        .as_ref()
        .and_then(|s| s.gpus.as_ref().ok())
        .cloned()
        .expect("gpus");
    assert_eq!(st.slow_gpu(&list).map(|g| g.index), Some(0));
    let fast_gpus = st
        .fast
        .as_ref()
        .and_then(|f| f.gpus.as_ref().ok())
        .cloned()
        .expect("gpus");
    assert_eq!(
        st.slow_of(&fast_gpus[1]).map(|g| g.pcie_tx.clone()),
        Some(Ok(7 * MB))
    );
    assert_eq!(
        view::failing_sources(&st),
        0,
        "falha da GPU 1 não conta com a GPU 0 exibida"
    );
    st.next_gpu();
    assert_eq!(st.slow_gpu(&list).map(|g| g.index), Some(1));
    assert_eq!(
        view::failing_sources(&st),
        1,
        "a GPU 1 exibida traz a falha dela"
    );
    // Discos: o removido some, o trocado espera a releitura e não conta como falha.
    let readings: Vec<(u32, bool)> = st
        .disk_readings()
        .map(|r| (r.temp.number, r.current))
        .collect();
    assert!(!readings.iter().any(|(n, _)| *n == 9), "{readings:?}");
    assert!(readings.contains(&(0, false)), "{readings:?}");
}

/// Overview screenshot state: a D3D12 game through ETW with DLSS Frame Generation 4x (the most
/// complete Overview) and smooth load curves (the snapshot fixture uses ramps, poor to look at).
fn overview_shot_state() -> State {
    let mut st = State::new(1000);
    let wave = |i: u32, period: f64, phase: f64| {
        (0.5 + 0.5 * (f64::from(i) / period * std::f64::consts::TAU + phase).sin()).clamp(0.0, 1.0)
    };
    for i in 0..120u32 {
        let mut f = fast(i);
        if let Ok(c) = &mut f.cpu {
            c.usage = Ok(20.0 + 40.0 * wave(i, 47.0, 0.0));
            c.kernel = Ok(6.0 + 6.0 * wave(i, 47.0, 0.5));
            c.per_logical = Ok((0..16)
                .map(|n| 100.0 * wave(i, 23.0 + f64::from(n), f64::from(n)))
                .collect());
            c.freq_per_logical = Ok((0..16).map(|n| 3960.0 + 90.0 * f64::from(n % 4)).collect());
            c.freq_mhz = Ok(3930.0);
        }
        if let Ok(gpus) = &mut f.gpus {
            let g = &mut gpus[0];
            g.usage = Ok((60.0 + 35.0 * wave(i, 61.0, 1.0)).round() as u32);
            g.encoder = Ok(27);
            g.decoder = Ok(3);
            g.mem_activity = Ok(33);
            g.temp = Ok(63);
            g.power = Ok((198.0, 300.0));
            g.other_engine = Ok(("Copy".into(), 8));
        }
        if let Ok(nics) = &mut f.nics {
            nics[1].send = Ok(400_000.0 + 500_000.0 * wave(i, 29.0, 0.3));
            nics[1].recv = Ok(1_000_000.0 + 3_500_000.0 * wave(i, 31.0, 2.0));
        }
        st.push_fast(f);
        let mut s = game();
        if let Ok(g) = &mut s.game {
            g.name = "game_d3d12.exe".into();
            g.api = "D3D12";
            g.source = crate::model::FrameSource::Etw;
            g.fps = Ok(166.0 + 40.0 * wave(i, 40.0, 0.0));
            g.peak_ms = Some(if i % 13 == 0 {
                14.8
            } else {
                5.0 + 1.5 * wave(i, 17.0, 1.0)
            });
            g.framegen = Some(crate::model::FrameGen {
                real_fps: 45.0,
                multiplier: Some(4),
                effective: Some(4.0),
            });
            g.frametime = Ok((5.55, 4.4, 14.8));
            g.lows = Ok((134.0, 93.0));
            g.gpu_time = Ok((4.6, 5.3));
        }
        st.push_fps(s);
    }
    st.slow = Some(slow().into());
    st
}

/// Capturas da documentação (`docs/images/*.png`): escreve o HTML de cada aba, com os dados
/// fixos destes testes, em `WINTOP_SHOTS_DIR`; `scripts/screenshots.ps1` passa pelo navegador
/// headless em 2× DPI. Rodar a cada release (o rodapé mostra a versão).
#[test]
#[ignore = "gera as capturas da documentação (scripts/screenshots.ps1)"]
fn capturas_da_documentacao() {
    let dir = std::path::PathBuf::from(
        std::env::var("WINTOP_SHOTS_DIR").expect("WINTOP_SHOTS_DIR com a pasta de saída"),
    );
    std::fs::create_dir_all(&dir).expect("pasta das capturas");
    // Com NO_COLOR a interface cai no modo monocromático (seleção invertida): captura errada.
    assert!(
        !super::theme::no_color(),
        "NO_COLOR definido: limpe a variável antes (scripts/screenshots.ps1 já limpa)"
    );
    let mut st = overview_shot_state();
    st.clock = "20:15:42".into();
    let mut shots = vec![("overview", st, 160u16, 48u16)];
    for (name, tab, w, h) in [
        ("processes", view::Tab::Processes, 190, 44),
        ("gpu", view::Tab::Gpu, 160, 44),
        ("sensors", view::Tab::Sensors, 160, 30),
    ] {
        let mut st = if tab == view::Tab::Sensors {
            sensors_shot_state()
        } else {
            // The Overview history, so the CPU and GPU boxes over the tables show real curves.
            let mut st = overview_shot_state();
            st.set_tab(tab);
            let mut s = slow();
            s.procs = Some(Arc::new(Ok(proc_list())));
            if let Ok(g) = &mut s.gpus {
                g[0].procs = Some(Arc::new(Ok(gpu_list())));
            }
            st.push_slow(s);
            st
        };
        st.clock = "20:15:42".into();
        if tab == view::Tab::Gpu {
            st.runtimes.insert(
                1784,
                (
                    "dwm.exe".into(),
                    view::RuntimeStatus::Ready(Ok(vec!["D3D11", "D3D12"])),
                ),
            );
        }
        shots.push((name, st, w, h));
    }
    // Screens added in 1.7.0: Events tab, F2 Options menu and the Process Detail modal.
    let mut events = sample_events_state_with_game("game_d3d12.exe");
    events.clock = "20:15:42".into();
    shots.push(("events", events, 120, 22));
    let mut options = filled();
    options.prefs.theme = "default".into();
    options.clock = "20:15:42".into();
    options.modal = view::Modal::Options(view::OptionsUi::default());
    shots.push(("options", options, 120, 30));
    let mut detail = sample_detail_state();
    detail.clock = "20:15:42".into();
    shots.push(("process-detail", detail, 120, 30));
    // Nomes dos fixtures que não servem numa imagem pública (teste de nome longo em português).
    let rename = |n: &mut String| {
        if n == "deadlock.exe" {
            *n = "game_d3d12.exe".into();
        } else if n.chars().count() > 30 {
            *n = "obs64.exe".into();
        }
    };
    for (_, st, _, _) in &mut shots {
        if let Some(Ok(l)) = st.procs.as_mut().map(Arc::make_mut) {
            for p in l.iter_mut() {
                let old = p.name.clone();
                rename(&mut p.name);
                if let Some(path) = &mut p.path {
                    *path = path.replace(&old, &p.name);
                }
            }
        }
        if let Some(Ok(l)) = st.gpu_procs.as_mut().map(Arc::make_mut) {
            l.iter_mut().for_each(|p| rename(&mut p.name));
        }
    }
    for (name, mut st, w, h) in shots {
        let mut t = Terminal::new(TestBackend::new(w, h)).expect("terminal de teste");
        // Sixel is the default renderer in the portable Windows Terminal; like the event loop,
        // it is off while a modal is open (the modal screens keep braille).
        super::sixel::begin_frame(matches!(st.modal, view::Modal::None));
        let mut items = Vec::new();
        t.draw(|f| {
            view::draw(f, &mut st);
            items = super::sixel::take_items();
        })
        .expect("desenho");
        let mut enc = super::sixel::Encoder::default();
        let mut overlays = Vec::new();
        for (i, item) in items.iter().enumerate() {
            let rect = item.rect();
            // The event loop never paints the bottom row (footer) either.
            if rect.bottom() >= h || rect.width == 0 || rect.height == 0 {
                continue;
            }
            let Some((bmp, w_px, h_px)) = sixel_to_bmp(enc.encode_single(item, SHOT_CELL)) else {
                continue;
            };
            let file = format!("{name}-{i}.bmp");
            std::fs::write(dir.join(&file), bmp).expect("bmp");
            overlays.push((rect.x, rect.y, w_px, h_px, file));
        }
        let (html, size) = shot_html(t.backend().buffer(), w, h, &overlays);
        std::fs::write(dir.join(format!("{name}.html")), html).expect("html");
        std::fs::write(dir.join(format!("{name}.size")), size).expect("tamanho");
    }
}

/// Sensors tab for the screenshots: five minutes of smoothly varying temperatures, so the
/// temperature graphs have a history to show (the snapshot fixture holds a single bucket).
fn sensors_shot_state() -> State {
    let wave = |i: u32, period: f64, phase: f64| {
        (0.5 + 0.5 * (f64::from(i) / period * std::f64::consts::TAU + phase).sin()).clamp(0.0, 1.0)
    };
    let mut st = State::new(1000);
    st.set_tab(view::Tab::Sensors);
    for i in 0..300u32 {
        let mut f = fast(i);
        let tctl = 52.0 + 14.0 * wave(i, 97.0, 0.0);
        if let Ok(c) = &mut f.cpu_sensors {
            c.tctl = Ok(tctl);
            c.ccds = Ok(vec![("CCD1".into(), tctl - 3.0)]);
        }
        if let Ok(gpus) = &mut f.gpus {
            gpus[0].temp = Ok((44.0 + 14.0 * wave(i, 131.0, 1.0)).round() as u32);
        }
        st.push_fast(f);
        if i % 5 == 0 {
            let mut sl = slow();
            if let Ok(list) = &mut sl.disk_temps {
                let deg = |base: f64, amp: f64, period: f64, phase: f64| {
                    Ok((base + amp * wave(i, period, phase)).round() as i16)
                };
                list[0].celsius = deg(36.0, 5.0, 157.0, 0.5);
                list[2].celsius = deg(43.0, 8.0, 113.0, 2.0);
                list[3].celsius = deg(38.0, 4.0, 199.0, 3.0);
            }
            st.push_slow(sl);
        }
    }
    st
}

/// Cell size, in device pixels, that the screenshots encode the Sixel graphs at: about the
/// HTML cell (8.203125 x 16.27 CSS px) at the 2x device scale factor of `scripts/screenshots.ps1`.
const SHOT_CELL: crate::terminal::caps::CellPx = crate::terminal::caps::CellPx {
    width: 16,
    height: 32,
};

/// Decodes the Sixel image that `sixel::Encoder` writes (`DCS P1;1;0 q`, raster attributes,
/// `#reg;2;r;g;b` palette, `!n` repeats, `$` and `-`) into a 24-bit BMP, the format the browser
/// can show without an image crate. Pixels the image leaves unset keep the window background.
/// Returns the file and its size in pixels.
fn sixel_to_bmp(data: &[u8]) -> Option<(Vec<u8>, usize, usize)> {
    let start = data.iter().position(|&b| b == b'q')? + 1;
    let data = &data[start..];
    let mut i = 0;
    let num = |i: &mut usize| -> usize {
        let mut v = 0usize;
        while *i < data.len() && data[*i].is_ascii_digit() {
            v = v * 10 + usize::from(data[*i] - b'0');
            *i += 1;
        }
        v
    };
    if data.first() != Some(&b'"') {
        return None;
    }
    i += 1;
    let mut raster = [0usize; 4];
    for (k, r) in raster.iter_mut().enumerate() {
        *r = num(&mut i);
        if k < 3 {
            i += 1;
        }
    }
    let (w, h) = (raster[2], raster[3]);
    if w == 0 || h == 0 {
        return None;
    }
    let mut px = vec![[0x0cu8, 0x0c, 0x0c]; w * h];
    let mut palette = [[0u8; 3]; 256];
    let (mut reg, mut x, mut y) = (0usize, 0usize, 0usize);
    let pct = |v: usize| u8::try_from((v.min(100) * 255 + 50) / 100).unwrap_or(255);
    while i < data.len() {
        let c = data[i];
        match c {
            0x1b => break,
            b'#' => {
                i += 1;
                let mut args = vec![num(&mut i)];
                while i < data.len() && data[i] == b';' {
                    i += 1;
                    args.push(num(&mut i));
                }
                reg = args[0].min(255);
                if args.len() == 5 {
                    palette[reg] = [pct(args[2]), pct(args[3]), pct(args[4])];
                }
                continue;
            }
            b'$' => x = 0,
            b'-' => {
                x = 0;
                y += 6;
            }
            b'!' | b'?'..=b'~' => {
                let mut count = 1;
                if c == b'!' {
                    i += 1;
                    count = num(&mut i);
                }
                let bits = data.get(i).copied().unwrap_or(b'?').wrapping_sub(63);
                for dx in 0..count {
                    for k in 0..6 {
                        if bits & (1 << k) != 0 && x + dx < w && y + k < h {
                            px[(y + k) * w + x + dx] = palette[reg];
                        }
                    }
                }
                x += count;
            }
            _ => {}
        }
        i += 1;
    }
    let row = (w * 3).div_ceil(4) * 4;
    let size = 54 + row * h;
    let mut bmp = Vec::with_capacity(size);
    let le32 = |v: usize| u32::try_from(v).unwrap_or(u32::MAX).to_le_bytes();
    bmp.extend_from_slice(b"BM");
    bmp.extend_from_slice(&le32(size));
    bmp.extend_from_slice(&[0; 4]);
    bmp.extend_from_slice(&le32(54));
    bmp.extend_from_slice(&le32(40));
    bmp.extend_from_slice(&le32(w));
    bmp.extend_from_slice(&le32(h));
    bmp.extend_from_slice(&[1, 0, 24, 0]);
    bmp.extend_from_slice(&[0; 4]);
    bmp.extend_from_slice(&le32(row * h));
    bmp.extend_from_slice(&[0; 16]);
    for yy in (0..h).rev() {
        let line = bmp.len();
        for p in &px[yy * w..(yy + 1) * w] {
            bmp.extend_from_slice(&[p[2], p[1], p[0]]);
        }
        bmp.resize(line + row, 0);
    }
    Some((bmp, w, h))
}

/// HTML de uma tela: janela escura com barra de título e a grade de células na Cascadia Mono
/// (avanço de 0.5859375 em: 8.203125 px a 14 px), com as imagens Sixel (`overlays`: coluna,
/// linha, largura e altura em pixels e arquivo) por cima das células que elas cobrem. Devolve
/// também o tamanho da janela ("L,A").
fn shot_html(
    buf: &ratatui::buffer::Buffer,
    w: u16,
    h: u16,
    overlays: &[(u16, u16, usize, usize, String)],
) -> (String, String) {
    use ratatui::style::{Color, Modifier};
    const FONT_PX: f64 = 14.0;
    const LINE: f64 = 1.162_109_375;
    const PAD: f64 = 14.0;
    const BAR: f64 = 34.0;
    // Background of the portable Windows Terminal (default scheme), the same one the Sixel
    // images paint (`sixel::active_bg_rgb` without a theme background).
    const BG: &str = "#0c0c0c";
    let th = super::theme::th();
    let hex = |c: Color, fallback: Color| -> String {
        let c = if c == Color::Reset { fallback } else { c };
        match c {
            Color::Rgb(r, g, b) => format!("#{r:02x}{g:02x}{b:02x}"),
            Color::Black => "#15161e".into(),
            Color::Red | Color::LightRed => "#f7768e".into(),
            Color::Green | Color::LightGreen => "#9ece6a".into(),
            Color::Yellow | Color::LightYellow => "#e0af68".into(),
            Color::Blue | Color::LightBlue => "#7aa2f7".into(),
            Color::Magenta | Color::LightMagenta => "#bb9af7".into(),
            Color::Cyan | Color::LightCyan => "#7dcfff".into(),
            Color::Gray | Color::White => "#c8ccd4".into(),
            Color::DarkGray => "#565f89".into(),
            _ => BG.into(),
        }
    };
    let esc = |s: &str| {
        s.replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
    };
    let mut body = String::new();
    for y in 0..h {
        let mut run_style = String::new();
        let mut run = String::new();
        let mut cover = 0;
        for x in 0..w {
            // Símbolo largo (2 colunas) cobre a célula seguinte.
            if cover > 0 {
                cover -= 1;
                continue;
            }
            let c = &buf[(x, y)];
            cover = ratatui::text::Span::raw(c.symbol())
                .width()
                .saturating_sub(1);
            let (mut fg, mut bg) = (hex(c.fg, th.text), hex(c.bg, Color::Rgb(0x0c, 0x0c, 0x0c)));
            if c.modifier.contains(Modifier::REVERSED) {
                std::mem::swap(&mut fg, &mut bg);
            }
            let mut style = format!("color:{fg};");
            if bg != BG {
                style.push_str(&format!("background:{bg};"));
            }
            if c.modifier.contains(Modifier::BOLD) {
                style.push_str("font-weight:700;");
            }
            if c.modifier.contains(Modifier::DIM) {
                style.push_str("opacity:.6;");
            }
            if c.modifier.contains(Modifier::ITALIC) {
                style.push_str("font-style:italic;");
            }
            if c.modifier.contains(Modifier::UNDERLINED) {
                style.push_str("text-decoration:underline;");
            }
            if style != run_style && !run.is_empty() {
                body.push_str(&format!("<span style=\"{run_style}\">{}</span>", esc(&run)));
                run.clear();
            }
            run_style = style;
            run.push_str(c.symbol());
        }
        if !run.is_empty() {
            body.push_str(&format!("<span style=\"{run_style}\">{}</span>", esc(&run)));
        }
        body.push('\n');
    }
    let cell_w = FONT_PX * 0.585_937_5;
    let cell_h = FONT_PX * LINE;
    let mut images = String::new();
    for (x, y, w_px, h_px, file) in overlays {
        let left = PAD + f64::from(*x) * cell_w;
        let top = BAR + PAD + f64::from(*y) * cell_h;
        let iw = *w_px as f64 * cell_w / f64::from(SHOT_CELL.width);
        let ih = *h_px as f64 * cell_h / f64::from(SHOT_CELL.height);
        images.push_str(&format!(
            "<img src=\"{file}\" style=\"position:absolute;left:{left:.3}px;top:{top:.3}px;\
             width:{iw:.3}px;height:{ih:.3}px\">"
        ));
    }
    let width = (f64::from(w) * cell_w + 2.0 * PAD).ceil();
    let height = (f64::from(h) * cell_h + 2.0 * PAD + BAR).ceil();
    let html = format!(
        r#"<!doctype html><html><head><meta charset="utf-8"><style>
html,body{{margin:0;background:{BG};overflow:hidden}}
.bar{{height:{BAR}px;display:flex;align-items:center;gap:8px;padding:0 14px;background:#1b1c26;
font:13px "Segoe UI",sans-serif;color:#c8ccd4}}
.d{{width:12px;height:12px;border-radius:50%}}
pre{{margin:0;padding:{PAD}px;font:{FONT_PX}px/{LINE} "Cascadia Mono",monospace;white-space:pre;
font-variant-ligatures:none}}
</style></head><body><div class="bar"><span class="d" style="background:#ff5f57"></span>
<span class="d" style="background:#febc2e"></span><span class="d" style="background:#28c840"></span>
<span style="margin-left:10px">wintop v{}</span></div><pre>{body}</pre>{images}</body></html>"#,
        env!("CARGO_PKG_VERSION")
    );
    (html, format!("{width},{height}"))
}

#[test]
fn vacated_sixel_runs_only_erase_blank_uncovered_cells() {
    let mut buf = ratatui::buffer::Buffer::empty(ratatui::layout::Rect::new(0, 0, 20, 6));
    // Row 4 cols 2..8 now holds new wrapped legend text written by ratatui; cols 8..12 are blank.
    for (i, ch) in "legend".chars().enumerate() {
        buf[(2 + i as u16, 4)].set_char(ch);
    }
    let prev = vec![super::sixel::SixelItem::Meter {
        rect: ratatui::layout::Rect::new(2, 2, 10, 3),
        value: 0.5,
    }];
    // Rect shrank from height 3 (rows 2..5) to height 2 (rows 2..4).
    let cur = vec![super::sixel::SixelItem::Meter {
        rect: ratatui::layout::Rect::new(2, 2, 10, 2),
        value: 0.5,
    }];
    let mut runs = Vec::new();
    super::present::collect_vacated_runs(&prev, &cur, &buf, &mut runs);
    // The new bottom row (3) is erased whole: the image does not paint its last pixels. On row 4
    // only the blank tail (cols 8..12) needs space-erasing; "legend" is untouched.
    assert_eq!(runs, vec![(2, 3, 10), (8, 4, 4)]);
    // A rect that stayed keeps its bottom row, even under another one that went away: its image is
    // not sent again.
    let prev = [cur.clone(), prev].concat();
    super::present::collect_vacated_runs(&prev, &cur, &buf, &mut runs);
    assert_eq!(runs, vec![(8, 4, 4)]);
}

#[test]
fn overview_game_detect_and_exit_keeps_box_heights_stable() {
    let mut st = filled();
    // Simulate a realistic shared-VRAM breakdown that fits on 1 line without `game` and wraps to
    // 2 lines once `game` appears as a separate segment (reproducing the reported 1-line jump).
    let make_slow = |with_game_proc: bool| {
        let mut s = slow();
        if let Ok(gpus) = &mut s.gpus {
            gpus[0].shared = Ok(crate::model::VramBreakdown {
                total: 16 * GB,
                used: 300 * MB,
                segments: vec![
                    (crate::model::VramKind::App, 150 * MB),
                    (crate::model::VramKind::Compositor, 10 * MB),
                    (crate::model::VramKind::Browser, 20 * MB),
                    (crate::model::VramKind::System, 30 * MB),
                    (crate::model::VramKind::Free, 15 * GB),
                ],
                processes: if with_game_proc {
                    vec![crate::model::VramProc {
                        pid: 4242,
                        name: "game.exe".into(),
                        local: 42 * MB,
                        kind: crate::model::VramKind::App,
                    }]
                } else {
                    vec![]
                },
            });
            if with_game_proc && let Ok(v) = &mut gpus[0].vram {
                v.processes = vec![crate::model::VramProc {
                    pid: 4242,
                    name: "game.exe".into(),
                    local: 2 * GB,
                    kind: crate::model::VramKind::App,
                }];
            }
        }
        if with_game_proc {
            s.game_ram = Some((4242, 660 * MB));
        }
        s
    };
    let game_box_row = |out: &str| {
        out.lines()
            .position(|l| l.contains("╭ game") || l.contains("─ game"))
            .expect("game box border must be present")
    };

    // 1. Idle (no game)
    st.push_slow(make_slow(false));
    let mut idle_fps = game();
    idle_fps.game = neutral("no game in focus");
    st.push_fps(idle_fps.clone());
    let out_idle = render(&mut st, 210, 52);
    let y_idle = game_box_row(&out_idle);

    // 2. Game detected + allocates VRAM/shared VRAM + GPU throttles
    let mut active_fps = game();
    if let Ok(g) = &mut active_fps.game {
        g.pid = 4242;
    }
    st.push_fps(active_fps);
    st.push_slow(make_slow(true));
    let mut f = fast(2);
    if let Ok(gpus) = &mut f.gpus {
        gpus[0].throttle = Ok(vec!["power cap", "thermal"]);
    }
    st.push_fast(f);
    let out_game = render(&mut st, 210, 52);
    let y_game = game_box_row(&out_game);
    assert_eq!(
        y_game, y_idle,
        "game box jumped from row {y_idle} to {y_game} when game was detected"
    );

    // 3. Game exits
    st.push_fps(idle_fps);
    st.push_slow(make_slow(false));
    let out_exit = render(&mut st, 210, 52);
    let y_exit = game_box_row(&out_exit);
    assert_eq!(
        y_exit, y_idle,
        "game box jumped from row {y_idle} to {y_exit} when game exited"
    );
}

#[test]
fn usage_pct_color_toggle_applies_consistently_across_panels() {
    let find_fg = |buf: &ratatui::buffer::Buffer, needle: &str| -> ratatui::style::Color {
        for y in 0..buf.area.height {
            let row: String = (0..buf.area.width).map(|x| buf[(x, y)].symbol()).collect();
            if let Some(pos) = row.find(needle) {
                let col = row[..pos].chars().count() as u16;
                return buf[(col, y)].fg;
            }
        }
        panic!("needle {needle:?} not found in buffer");
    };
    let th = super::theme::th();

    // Enabled: CPU total, per-core C15 (90%), GPU main (73%), GPU encode (73%), and Disk act (21%)
    // all receive gradient colors instead of plain `th.text`.
    let mut st_on = filled();
    st_on.prefs.color_usage_pct = true;
    let mut t_on = Terminal::new(TestBackend::new(210, 52)).expect("term");
    t_on.draw(|f| view::draw(f, &mut st_on)).expect("draw");
    let b_on = t_on.backend().buffer();
    for needle in ["33%", "90%", "73%", "21%"] {
        assert_ne!(
            find_fg(b_on, needle),
            th.text,
            "expected gradient color on {needle} when color_usage_pct=true"
        );
    }

    // Disabled: every one of those usage percentages uses plain `th.text`.
    let mut st_off = filled();
    st_off.prefs.color_usage_pct = false;
    let mut t_off = Terminal::new(TestBackend::new(210, 52)).expect("term");
    t_off.draw(|f| view::draw(f, &mut st_off)).expect("draw");
    let b_off = t_off.backend().buffer();
    for needle in ["33%", "90%", "73%", "21%"] {
        assert_eq!(
            find_fg(b_off, needle),
            th.text,
            "expected plain text color on {needle} when color_usage_pct=false"
        );
    }
}

/// Pins the exact Sixel bytes of a full Overview frame (FNV-1a over every item), so an encoder
/// optimization that should not change a pixel is checked byte for byte. A deliberate visual
/// change updates the snapshot.
#[test]
fn sixel_overview_bytes_are_stable() {
    let mut st = overview_shot_state();
    let mut t = Terminal::new(TestBackend::new(256, 68)).unwrap();
    super::sixel::begin_frame(true);
    t.draw(|f| view::draw(f, &mut st)).unwrap();
    let items = super::sixel::take_items();
    let mut enc = super::sixel::Encoder::default();
    let (mut hash, mut len) = (0xcbf2_9ce4_8422_2325_u64, 0usize);
    for it in &items {
        for &b in enc.encode_single(it, SHOT_CELL) {
            hash = (hash ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3);
            len += 1;
        }
    }
    insta::assert_snapshot!(format!(
        "{} items, {len} bytes, fnv1a {hash:016x}",
        items.len()
    ));
}
