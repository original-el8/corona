//! Declarative metric and panel registries for modular customization of `corona`.
//!
//! To add a new built-in metric or section:
//! 1. Add a variant to `GpuMetric` or `FlareSection` (and its `id`/`desc` + default order).
//! 2. Implement its renderer in `panels/gpu.rs` or `panels/flare.rs`.
//!
//! Users can also toggle any section at runtime (`--hide`, `--show`, `CORONA_HIDE`) or
//! display arbitrary Flare Prometheus scalars without recompiling via `--metric LABEL=prom_name[:unit]`.

use std::env;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GpuMetric {
    Sm,
    Bw,
    Vram,
    Power,
    Hist,
    Procs,
}

impl GpuMetric {
    pub const ALL: &'static [GpuMetric] = &[
        GpuMetric::Sm,
        GpuMetric::Bw,
        GpuMetric::Vram,
        GpuMetric::Power,
        GpuMetric::Hist,
        GpuMetric::Procs,
    ];

    pub fn id(self) -> &'static str {
        match self {
            Self::Sm => "gpu.sm",
            Self::Bw => "gpu.bw",
            Self::Vram => "gpu.vram",
            Self::Power => "gpu.pwr",
            Self::Hist => "gpu.hist",
            Self::Procs => "gpu.procs",
        }
    }

    pub fn desc(self) -> &'static str {
        match self {
            Self::Sm => "SM compute utilization bar and SM clock (MHz)",
            Self::Bw => "Memory controller bandwidth bar and memory clock (MHz)",
            Self::Vram => "VRAM allocation bar and GiB readout",
            Self::Power => "Power draw/limit bar, temperature, fan, and PCIe throughput",
            Self::Hist => "Scrolling SM compute waveform history",
            Self::Procs => "Top active compute processes on the GPU",
        }
    }

    pub fn parse(token: &str) -> Option<Self> {
        match token.trim().to_ascii_lowercase().as_str() {
            "gpu.sm" | "sm" => Some(Self::Sm),
            "gpu.bw" | "bw" => Some(Self::Bw),
            "gpu.vram" | "vram" => Some(Self::Vram),
            "gpu.pwr" | "gpu.power" | "pwr" | "power" => Some(Self::Power),
            "gpu.hist" | "hist" => Some(Self::Hist),
            "gpu.procs" | "procs" => Some(Self::Procs),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FlareSection {
    Kpi,
    Wave,
    Kv,
    HostCache,
    Mtp,
    Depth,
    Custom,
}

impl FlareSection {
    pub const ALL: &'static [FlareSection] = &[
        FlareSection::Kpi,
        FlareSection::Wave,
        FlareSection::Kv,
        FlareSection::HostCache,
        FlareSection::Mtp,
        FlareSection::Depth,
        FlareSection::Custom,
    ];

    pub fn id(self) -> &'static str {
        match self {
            Self::Kpi => "flare.kpi",
            Self::Wave => "flare.wave",
            Self::Kv => "flare.kv",
            Self::HostCache => "flare.host_cache",
            Self::Mtp => "flare.mtp",
            Self::Depth => "flare.depth",
            Self::Custom => "flare.custom",
        }
    }

    pub fn desc(self) -> &'static str {
        match self {
            Self::Kpi => "Headline KPI pills (DEC, PRE, STEP/TTFT, REQ)",
            Self::Wave => "Live decode tok/s scrolling waveform",
            Self::Kv => "Stacked active + prefix-cached KV bar and hit rate",
            Self::HostCache => "DRAM/NVMe host-cache occupancy and transfer bandwidth",
            Self::Mtp => "Speculative decoding mean tok/step, acceptance, and CUDA graphs",
            Self::Depth => "Per-depth speculative acceptance meters (d1..dN)",
            Self::Custom => "User-specified Prometheus scalar metrics (--metric)",
        }
    }

    pub fn parse(token: &str) -> Option<Self> {
        match token.trim().to_ascii_lowercase().as_str() {
            "flare.kpi" | "kpi" => Some(Self::Kpi),
            "flare.wave" | "wave" => Some(Self::Wave),
            "flare.kv" | "kv" => Some(Self::Kv),
            "flare.host_cache" | "host_cache" | "host" => Some(Self::HostCache),
            "flare.mtp" | "mtp" => Some(Self::Mtp),
            "flare.depth" | "depth" => Some(Self::Depth),
            "flare.custom" | "custom" => Some(Self::Custom),
            _ => None,
        }
    }
}

/// A runtime-configured Flare Prometheus scalar metric (`LABEL=prom_metric[:unit]`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CustomMetricSpec {
    pub label: String,
    pub prom_name: String,
    pub unit: String,
}

impl CustomMetricSpec {
    pub fn parse(raw: &str) -> Option<Self> {
        let (label_part, rest) = raw.split_once('=')?;
        let label = label_part.trim();
        let rest = rest.trim();
        if label.is_empty() || rest.is_empty() {
            return None;
        }
        let (prom_name, unit) = match rest.split_once(':') {
            Some((p, u)) => (p.trim(), u.trim()),
            None => (rest, ""),
        };
        if prom_name.is_empty() {
            return None;
        }
        Some(Self {
            label: label.to_string(),
            prom_name: prom_name.to_string(),
            unit: unit.to_string(),
        })
    }
}

#[derive(Clone, Debug)]
pub struct MetricsConfig {
    pub show_gpus: bool,
    pub show_flare: bool,
    pub gpu_metrics: Vec<GpuMetric>,
    pub flare_sections: Vec<FlareSection>,
    pub custom_metrics: Vec<CustomMetricSpec>,
}

impl Default for MetricsConfig {
    fn default() -> Self {
        Self {
            show_gpus: true,
            show_flare: true,
            gpu_metrics: GpuMetric::ALL.to_vec(),
            flare_sections: FlareSection::ALL.to_vec(),
            custom_metrics: Vec::new(),
        }
    }
}

impl MetricsConfig {
    pub fn from_args(hide_specs: &[String], show_specs: &[String], metric_specs: &[String]) -> Self {
        let mut cfg = Self::default();

        if let Ok(env_hide) = env::var("CORONA_HIDE") {
            cfg.apply_hide(&env_hide);
        }
        for spec in hide_specs {
            cfg.apply_hide(spec);
        }
        for spec in show_specs {
            cfg.apply_show(spec);
        }
        if let Ok(env_m) = env::var("CORONA_METRICS") {
            for tok in env_m.split(',') {
                if let Some(m) = CustomMetricSpec::parse(tok) {
                    cfg.custom_metrics.push(m);
                }
            }
        }
        for spec in metric_specs {
            for tok in spec.split(',') {
                if let Some(m) = CustomMetricSpec::parse(tok) {
                    cfg.custom_metrics.push(m);
                }
            }
        }
        cfg
    }

    pub fn apply_hide(&mut self, csv: &str) {
        for raw in csv.split(',') {
            let tok = raw.trim().to_ascii_lowercase();
            if tok.is_empty() {
                continue;
            }
            if tok == "gpu" || tok == "gpus" {
                self.show_gpus = false;
                continue;
            }
            if tok == "flare" {
                self.show_flare = false;
                continue;
            }
            if let Some(m) = GpuMetric::parse(&tok) {
                self.gpu_metrics.retain(|&x| x != m);
            }
            if let Some(s) = FlareSection::parse(&tok) {
                self.flare_sections.retain(|&x| x != s);
            }
        }
    }

    pub fn apply_show(&mut self, csv: &str) {
        let mut selected_gpu = Vec::new();
        let mut selected_flare = Vec::new();
        for raw in csv.split(',') {
            let tok = raw.trim().to_ascii_lowercase();
            if tok.is_empty() {
                continue;
            }
            if tok == "gpu" || tok == "gpus" {
                self.show_gpus = true;
                continue;
            }
            if tok == "flare" {
                self.show_flare = true;
                continue;
            }
            if let Some(m) = GpuMetric::parse(&tok) && !selected_gpu.contains(&m) {
                selected_gpu.push(m);
            }
            if let Some(s) = FlareSection::parse(&tok) && !selected_flare.contains(&s) {
                selected_flare.push(s);
            }
        }
        if !selected_gpu.is_empty() {
            self.gpu_metrics = selected_gpu;
        }
        if !selected_flare.is_empty() {
            self.flare_sections = selected_flare;
        }
    }
}

pub fn print_metrics_catalog() {
    println!("GPU card metrics (pass to --hide / --show or CORONA_HIDE):");
    for m in GpuMetric::ALL {
        println!("  {:<18} {}", m.id(), m.desc());
    }
    println!("\nFlare panel sections:");
    for s in FlareSection::ALL {
        println!("  {:<18} {}", s.id(), s.desc());
    }
    println!("\nPanels: gpu, flare");
    println!("Custom Prometheus scalars: --metric LABEL=flare_metric_name[:unit]");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hide_and_show_filter_metrics_and_parse_custom_specs() {
        let cfg = MetricsConfig::from_args(
            &["gpu.bw,flare.host_cache".into()],
            &[],
            &["BATCH=flare_active_batch:req".into()],
        );
        assert!(!cfg.gpu_metrics.contains(&GpuMetric::Bw));
        assert!(cfg.gpu_metrics.contains(&GpuMetric::Sm));
        assert!(!cfg.flare_sections.contains(&FlareSection::HostCache));
        assert_eq!(cfg.custom_metrics.len(), 1);
        assert_eq!(cfg.custom_metrics[0].label, "BATCH");
        assert_eq!(cfg.custom_metrics[0].prom_name, "flare_active_batch");
        assert_eq!(cfg.custom_metrics[0].unit, "req");
    }
}
