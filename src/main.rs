//! `corona` — Modular terminal telemetry dashboard for NVIDIA GPUs and Flare inference servers.

mod flare;
mod metrics;
mod nvml;
mod panels;
mod sys;
mod term;
mod theme;
mod ui;

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::env;
use std::io::{self, Write};
use std::process;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::flare::{FlareSnapshot, FlareTracker, ModelInfo, MtpDepthStat};
use crate::metrics::{MetricsConfig, print_metrics_catalog};
use crate::nvml::{GpuProcess, GpuSample, NvmlReader};
use crate::panels::{RenderState, render_frame};
use crate::sys::{HostReader, HostSample, hostname_short};
use crate::theme::{
    CapStyle, THEMES, Theme, find_theme, next_theme_name, persist_theme, resolve_caps,
    resolve_theme,
};

struct CliArgs {
    url: Option<String>,
    theme: Option<String>,
    caps: Option<String>,
    interval_s: f64,
    once: bool,
    demo_frame: bool,
    cols: Option<usize>,
    rows: Option<usize>,
    hide: Vec<String>,
    show: Vec<String>,
    metrics: Vec<String>,
    list_themes: bool,
    list_metrics: bool,
    help: bool,
}

fn parse_args() -> CliArgs {
    let mut out = CliArgs {
        url: None,
        theme: None,
        caps: None,
        interval_s: 0.5,
        once: false,
        demo_frame: false,
        cols: None,
        rows: None,
        hide: Vec::new(),
        show: Vec::new(),
        metrics: Vec::new(),
        list_themes: false,
        list_metrics: false,
        help: false,
    };
    let args: Vec<String> = env::args().skip(1).collect();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-h" | "--help" => out.help = true,
            "--once" => out.once = true,
            "--demo-frame" => out.demo_frame = true,
            "--themes" | "--list-themes" => out.list_themes = true,
            "--list-metrics" => out.list_metrics = true,
            "--cols" if i + 1 < args.len() => {
                if let Ok(v) = args[i + 1].parse::<usize>() {
                    out.cols = Some(v.clamp(60, 260));
                }
                i += 1;
            }
            "--rows" if i + 1 < args.len() => {
                if let Ok(v) = args[i + 1].parse::<usize>() {
                    out.rows = Some(v.clamp(16, 120));
                }
                i += 1;
            }
            "--url" | "-u" if i + 1 < args.len() => {
                out.url = Some(args[i + 1].clone());
                i += 1;
            }
            "--theme" | "-t" if i + 1 < args.len() => {
                out.theme = Some(args[i + 1].clone());
                i += 1;
            }
            "--caps" if i + 1 < args.len() => {
                out.caps = Some(args[i + 1].clone());
                i += 1;
            }
            "--interval" | "-i" if i + 1 < args.len() => {
                if let Ok(v) = args[i + 1].parse::<f64>() {
                    out.interval_s = v.clamp(0.2, 5.0);
                }
                i += 1;
            }
            "--hide" if i + 1 < args.len() => {
                out.hide.push(args[i + 1].clone());
                i += 1;
            }
            "--show" if i + 1 < args.len() => {
                out.show.push(args[i + 1].clone());
                i += 1;
            }
            "--metric" | "-m" if i + 1 < args.len() => {
                out.metrics.push(args[i + 1].clone());
                i += 1;
            }
            _ => {}
        }
        i += 1;
    }
    out
}

fn print_help() {
    println!(
        "\
corona {} — Modular NVIDIA GPU & Flare inference telemetry dashboard

USAGE:
  corona [OPTIONS]

OPTIONS:
  -u, --url <URL>          Explicit Flare server base URL (default: auto-discover)
  -t, --theme <NAME>       Color theme ({})
      --caps <round|block> Pill endcap style (default: round)
  -i, --interval <SECS>    Telemetry sampling interval in seconds (default: 0.5)
      --hide <CSV>         Hide panels or metrics (e.g. gpu.bw,flare.host_cache,flare)
      --show <CSV>         Show only specific GPU metrics or Flare sections in order
  -m, --metric <SPEC>      Add custom Flare Prometheus scalar: LABEL=prom_name[:unit]
      --list-metrics       List all built-in metric and panel IDs
      --once               Render a single frame to stdout and exit
      --themes             List available themes and exit
  -h, --help               Show this help message

INTERACTIVE KEYS:
  q / Esc                  Quit
  Space / p                Pause or resume sampling
  t                        Cycle theme (persists & syncs with agy-cockpit/tmux)
  c                        Toggle pill endcaps (round / block)
  Tab                      Cycle between discovered Flare instances
  + / -                    Decrease or increase sampling interval
  r                        Reset waveform history and re-scan Flare endpoints",
        env!("CARGO_PKG_VERSION"),
        THEMES
            .iter()
            .map(|t| t.name)
            .collect::<Vec<_>>()
            .join(", ")
    );
}

fn print_themes() {
    let active = resolve_theme(None).name;
    for t in THEMES {
        let mark = if t.name == active { " (active)" } else { "" };
        println!("{:<12}{} — {}", t.name, mark, t.desc);
    }
}

fn epoch_secs() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

struct App {
    nvml: NvmlReader,
    host_reader: HostReader,
    flare: FlareTracker,
    host_name: String,
    theme: &'static Theme,
    explicit_theme: bool,
    caps: CapStyle,
    metrics: MetricsConfig,
    interval_s: f64,
    paused: bool,
    host_sample: HostSample,
    gpus: Vec<GpuSample>,
    gpu_util_hist: HashMap<usize, VecDeque<f32>>,
    flare_snap: Option<FlareSnapshot>,
}

impl App {
    fn new(args: &CliArgs) -> Self {
        let theme = resolve_theme(args.theme.as_deref());
        let caps = resolve_caps(args.caps.as_deref());
        let metrics = MetricsConfig::from_args(&args.hide, &args.show, &args.metrics);
        Self {
            nvml: NvmlReader::new(),
            host_reader: HostReader::new(),
            flare: FlareTracker::new(args.url.clone()),
            host_name: hostname_short(),
            theme,
            explicit_theme: args.theme.is_some(),
            caps,
            metrics,
            interval_s: args.interval_s,
            paused: false,
            host_sample: HostSample::default(),
            gpus: Vec::new(),
            gpu_util_hist: HashMap::new(),
            flare_snap: None,
        }
    }

    fn sample_all(&mut self) {
        if !self.explicit_theme {
            self.theme = resolve_theme(None);
        }
        self.host_sample = self.host_reader.sample();
        if self.metrics.show_gpus {
            self.gpus = self.nvml.sample();
            for g in &self.gpus {
                let hist = self
                    .gpu_util_hist
                    .entry(g.index)
                    .or_insert_with(|| VecDeque::with_capacity(80));
                if hist.len() >= 80 {
                    hist.pop_front();
                }
                hist.push_back(g.util_gpu.unwrap_or(0.0));
            }
        }
        if self.metrics.show_flare {
            self.flare_snap = self.flare.poll();
        }
    }

    fn render(&self, cols: usize, rows: usize) -> String {
        let st = RenderState {
            theme: self.theme,
            caps: self.caps,
            metrics: &self.metrics,
            host: &self.host_name,
            host_sample: &self.host_sample,
            gpus: &self.gpus,
            gpu_util_hist: &self.gpu_util_hist,
            flare: self.flare_snap.as_ref(),
            flare_decode_hist: &self.flare.decode_hist,
            paused: self.paused,
            interval_s: self.interval_s,
            now_s: epoch_secs(),
        };
        render_frame(&st, cols, rows)
    }

    fn cycle_theme(&mut self) {
        let nxt = next_theme_name(self.theme.name);
        if let Some(t) = find_theme(nxt) {
            self.theme = t;
            self.explicit_theme = false;
            persist_theme(t.name, self.caps);
        }
    }

    fn toggle_caps(&mut self) {
        self.caps = match self.caps {
            CapStyle::Round => CapStyle::Block,
            CapStyle::Block => CapStyle::Round,
        };
        persist_theme(self.theme.name, self.caps);
    }
}

fn render_demo_frame(
    theme: &'static Theme,
    caps: CapStyle,
    metrics: &MetricsConfig,
    cols: usize,
    rows: usize,
) -> String {
    let host_sample = HostSample {
        cpu_pct: 18.4,
        mem_used_bytes: 96 * 1024 * 1024 * 1024,
        mem_total_bytes: 256 * 1024 * 1024 * 1024,
        cpu_temp_c: Some(54.0),
        host_power_w: Some(86.0),
    };
    let gib: u64 = 1024 * 1024 * 1024;
    let gpus = vec![
        GpuSample {
            index: 0,
            name: "NVIDIA RTX PRO 6000 Blackwell Max-Q Workstation Edition".into(),
            short: "PRO6K".into(),
            util_gpu: Some(2.0),
            util_mem_bw: Some(1.0),
            mem_used: Some(gib / 2),
            mem_total: Some(96 * gib),
            temp_c: Some(37),
            power_w: Some(11.4),
            power_limit_w: Some(300.0),
            sm_clk_mhz: Some(210),
            sm_max_mhz: Some(2617),
            mem_clk_mhz: Some(405),
            mem_max_mhz: Some(14001),
            pstate: Some("P8".into()),
            fan_pct: Some(30),
            pcie_tx_kbs: Some(4200),
            pcie_rx_kbs: Some(1900),
            throttle: vec![],
            procs: vec![],
        },
        GpuSample {
            index: 1,
            name: "NVIDIA GB300".into(),
            short: "GB300".into(),
            util_gpu: Some(93.0),
            util_mem_bw: Some(84.0),
            mem_used: Some(214 * gib),
            mem_total: Some(251 * gib),
            temp_c: Some(62),
            power_w: Some(746.0),
            power_limit_w: Some(1300.0),
            sm_clk_mhz: Some(1980),
            sm_max_mhz: Some(2100),
            mem_clk_mhz: Some(3996),
            mem_max_mhz: Some(3996),
            pstate: Some("P0".into()),
            fan_pct: None,
            pcie_tx_kbs: Some(184_000),
            pcie_rx_kbs: Some(92_400),
            throttle: vec![],
            procs: vec![GpuProcess {
                pid: 4120,
                name: "flare-serve".into(),
                used_bytes: 213 * gib,
            }],
        },
    ];
    let mut gpu_util_hist: HashMap<usize, VecDeque<f32>> = HashMap::new();
    gpu_util_hist.insert(
        0,
        VecDeque::from(
            (0..64)
                .map(|i| match i % 7 {
                    0 | 3 => 1.0,
                    5 => 3.0,
                    _ => 2.0,
                })
                .collect::<Vec<f32>>(),
        ),
    );
    gpu_util_hist.insert(
        1,
        VecDeque::from(
            (0..64)
                .map(|i| {
                    let t = i as f32;
                    let ramp = (t / 12.0).min(1.0);
                    let wave = 5.5 * (t * 0.42).sin() + 3.0 * (t * 0.91).cos();
                    (22.0 + 70.0 * ramp + wave).clamp(15.0, 99.0)
                })
                .collect::<Vec<f32>>(),
        ),
    );
    let mut raw_metrics = BTreeMap::new();
    raw_metrics.insert("flare_active_requests".into(), 3.0);
    raw_metrics.insert("flare_free_request_slots".into(), 5.0);
    let flare_snap = FlareSnapshot {
        url: "http://127.0.0.1:8080".into(),
        endpoint_count: 1,
        endpoint_idx: 0,
        model: ModelInfo {
            id: "Qwen3.5-397B-A17B-FP4".into(),
            max_model_len: Some(262_144),
            max_concurrency: Some(8),
            prefill_chunk_size: Some(4096),
        },
        uptime_s: Some(15_420.0),
        active_reqs: 3,
        max_conc: 8,
        pending_reqs: 0,
        completed_reqs: 148,
        cancelled_reqs: 1,
        live_decode_tps: Some(318.4),
        tps_1m: 284.2,
        live_prefill_tps: Some(4820.0),
        prefill_total: 1_840_000.0,
        generated_total: 412_500.0,
        step_ms: Some(9.4),
        ttft_ms: Some(112.0),
        kv_total: 4096.0,
        kv_active: 1480.0,
        kv_cached: 1720.0,
        cache_hit_rate: Some(0.84),
        cache_reused_toks: 960_000.0,
        checkpoints: 12,
        host_cache_mem_bytes: 28.0 * (gib as f64),
        host_cache_disk_bytes: 0.0,
        host_cache_in_bps: 3.4 * 1e9,
        host_cache_out_bps: 1.8 * 1e9,
        mtp_depths: vec![
            MtpDepthStat { depth: 1, rate: 0.89, live: true },
            MtpDepthStat { depth: 2, rate: 0.74, live: true },
            MtpDepthStat { depth: 3, rate: 0.58, live: true },
            MtpDepthStat { depth: 4, rate: 0.41, live: true },
        ],
        mtp_accept_rate: Some(0.655),
        mean_toks_per_step: Some(3.62),
        draft_rounds: 94_200,
        graphs: vec![
            ("decode_b1".into(), 68_400.0),
            ("decode_b3".into(), 21_900.0),
            ("prefill".into(), 3_900.0),
        ],
        raw_metrics,
    };
    let decode_hist = VecDeque::from(
        (0..80)
            .map(|i| {
                let t = i as f64;
                let ramp = (t / 16.0).min(1.0);
                let wave = 24.0 * (t * 0.31).sin() + 14.0 * (t * 0.77).cos();
                (64.0 + 248.0 * ramp + wave).clamp(40.0, 342.0)
            })
            .collect::<Vec<f64>>(),
    );
    let st = RenderState {
        theme,
        caps,
        metrics,
        host: "workstation",
        host_sample: &host_sample,
        gpus: &gpus,
        gpu_util_hist: &gpu_util_hist,
        flare: Some(&flare_snap),
        flare_decode_hist: &decode_hist,
        paused: false,
        interval_s: 0.5,
        now_s: 100.3,
    };
    render_frame(&st, cols, rows)
        .replace("\x1b[H", "")
        .replace("\x1b[J", "")
}

fn main() {
    let args = parse_args();
    if args.help {
        print_help();
        return;
    }
    if args.list_themes {
        print_themes();
        return;
    }
    if args.list_metrics {
        print_metrics_catalog();
        return;
    }

    if args.demo_frame {
        let theme = resolve_theme(args.theme.as_deref());
        let caps = resolve_caps(args.caps.as_deref());
        let metrics = MetricsConfig::from_args(&args.hide, &args.show, &args.metrics);
        let (dcols, drows) = term::terminal_size();
        let cols = args.cols.unwrap_or(dcols);
        let rows = args.rows.unwrap_or(drows);
        println!("{}", render_demo_frame(theme, caps, &metrics, cols, rows));
        return;
    }

    let mut app = App::new(&args);

    if args.once || !term::is_tty() {
        app.sample_all();
        thread::sleep(Duration::from_millis(250));
        app.sample_all();
        let (dcols, drows) = term::terminal_size();
        let cols = args.cols.unwrap_or(dcols);
        let rows = args.rows.unwrap_or(drows);
        let frame = app
            .render(cols, rows)
            .replace("\x1b[H", "")
            .replace("\x1b[J", "");
        println!("{}", frame);
        return;
    }

    let raw = match term::RawTerminal::enter() {
        Ok(r) => r,
        Err(e) => {
            eprintln!("corona: failed to initialize terminal: {}", e);
            process::exit(1);
        }
    };

    let mut next_sample = Instant::now();
    let anim_tick = Duration::from_millis(100);
    let mut sampled_once = false;

    loop {
        let now = Instant::now();
        if (!app.paused && now >= next_sample) || !sampled_once {
            app.sample_all();
            sampled_once = true;
            next_sample = Instant::now() + Duration::from_secs_f64(app.interval_s);
        }

        let _ = term::take_resized();
        let (cols, rows) = term::terminal_size();
        let frame = app.render(cols, rows);
        {
            let mut out = io::stdout().lock();
            if out.write_all(frame.as_bytes()).is_err() || out.flush().is_err() {
                break;
            }
        }

        let wait_ms = next_sample
            .saturating_duration_since(Instant::now())
            .min(anim_tick)
            .as_millis() as i32;

        if let Some(key) = raw.poll_key(wait_ms.max(25)) {
            match key {
                b'q' | b'Q' | 0x1b | 0x03 => break,
                b' ' | b'p' | b'P' => app.paused = !app.paused,
                b't' | b'T' => app.cycle_theme(),
                b'c' | b'C' => app.toggle_caps(),
                b'\t' => {
                    app.flare.cycle_endpoint();
                    next_sample = Instant::now();
                }
                b'r' | b'R' => {
                    app.flare.reset_history();
                    app.gpu_util_hist.clear();
                    next_sample = Instant::now();
                }
                b'+' | b'=' => {
                    app.interval_s = (app.interval_s - 0.25).max(0.25);
                    next_sample = Instant::now();
                }
                b'-' | b'_' => {
                    app.interval_s = (app.interval_s + 0.25).min(2.0);
                }
                _ => {}
            }
        }
    }
}
