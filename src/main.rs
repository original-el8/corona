//! `corona` — Terminal telemetry dashboard for NVIDIA GPUs and Flare inference servers.

mod flare;
mod nvml;
mod render;
mod sys;
mod term;
mod theme;

use std::collections::{HashMap, VecDeque};
use std::env;
use std::io::{self, Write};
use std::process;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::flare::{FlareSnapshot, FlareTracker};
use crate::nvml::{GpuSample, NvmlReader};
use crate::render::{RenderState, render_frame};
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
    list_themes: bool,
    help: bool,
}

fn parse_args() -> CliArgs {
    let mut out = CliArgs {
        url: None,
        theme: None,
        caps: None,
        interval_s: 0.5,
        once: false,
        list_themes: false,
        help: false,
    };
    let args: Vec<String> = env::args().skip(1).collect();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-h" | "--help" => out.help = true,
            "--once" => out.once = true,
            "--themes" | "--list-themes" => out.list_themes = true,
            "--url" | "-u" => {
                if i + 1 < args.len() {
                    out.url = Some(args[i + 1].clone());
                    i += 1;
                }
            }
            "--theme" | "-t" => {
                if i + 1 < args.len() {
                    out.theme = Some(args[i + 1].clone());
                    i += 1;
                }
            }
            "--caps" => {
                if i + 1 < args.len() {
                    out.caps = Some(args[i + 1].clone());
                    i += 1;
                }
            }
            "--interval" | "-i" => {
                if i + 1 < args.len() {
                    if let Ok(v) = args[i + 1].parse::<f64>() {
                        out.interval_s = v.clamp(0.2, 5.0);
                    }
                    i += 1;
                }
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
corona {} — NVIDIA GPU & Flare inference telemetry dashboard

USAGE:
  corona [OPTIONS]

OPTIONS:
  -u, --url <URL>          Explicit Flare server base URL (default: auto-discover)
  -t, --theme <NAME>       Color theme ({})
      --caps <round|block> Pill endcap style (default: round)
  -i, --interval <SECS>    Telemetry sampling interval in seconds (default: 0.5)
      --once               Render a single frame to stdout and exit
      --themes             List available themes and exit
  -h, --help               Show this help message

INTERACTIVE KEYS:
  q / Esc                  Quit
  Space / p                Pause or resume sampling
  t                        Cycle theme (persists & syncs with agy/tmux when present)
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
        Self {
            nvml: NvmlReader::new(),
            host_reader: HostReader::new(),
            flare: FlareTracker::new(args.url.clone()),
            host_name: hostname_short(),
            theme,
            explicit_theme: args.theme.is_some(),
            caps,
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
        self.flare_snap = self.flare.poll();
    }

    fn render(&self, cols: usize, rows: usize) -> String {
        let st = RenderState {
            theme: self.theme,
            caps: self.caps,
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

    let mut app = App::new(&args);

    if args.once || !term::is_tty() {
        app.sample_all();
        thread::sleep(Duration::from_millis(250));
        app.sample_all();
        let (cols, rows) = term::terminal_size();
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
    // 10 FPS visual animation cadence while hardware/HTTP sampling stays on `interval_s`.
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
                    app.interval_s = (app.interval_s / 2.0).max(0.25);
                    next_sample = Instant::now();
                }
                b'-' | b'_' => {
                    app.interval_s = (app.interval_s * 2.0).min(2.0);
                    next_sample = Instant::now();
                }
                _ => {}
            }
        }
    }
}
