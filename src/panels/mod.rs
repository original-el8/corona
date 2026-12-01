//! Modular dashboard panels: header/footer, GPU silicon cards, and Flare inference panel.

pub mod flare;
pub mod gpu;
pub mod header;

use std::collections::{HashMap, VecDeque};

use crate::flare::FlareSnapshot;
use crate::metrics::MetricsConfig;
use crate::nvml::GpuSample;
use crate::sys::HostSample;
use crate::theme::{CapStyle, Theme};
use crate::ui::{RESET, draw_card, fg, hstack_cards, pad_ansi};

pub struct RenderState<'a> {
    pub theme: &'a Theme,
    pub caps: CapStyle,
    pub metrics: &'a MetricsConfig,
    pub host: &'a str,
    pub host_sample: &'a HostSample,
    pub gpus: &'a [GpuSample],
    pub gpu_util_hist: &'a HashMap<usize, VecDeque<f32>>,
    pub flare: Option<&'a FlareSnapshot>,
    pub flare_decode_hist: &'a VecDeque<f64>,
    pub paused: bool,
    pub interval_s: f64,
    pub now_s: f64,
}

pub fn render_frame(st: &RenderState<'_>, cols: usize, rows: usize) -> String {
    let cols = cols.max(60);
    let rows = rows.max(16);

    let mut lines: Vec<String> = Vec::with_capacity(rows + 2);
    lines.push(header::render_header(st, cols));
    lines.push(String::new());

    if st.metrics.show_gpus {
        let compact_gpu = rows < 28;
        if st.gpus.len() >= 2 && cols >= 112 {
            let gap = 2;
            let left_w = (cols - gap) / 2;
            let right_w = cols - gap - left_w;
            let mut i = 0;
            while i < st.gpus.len() {
                if i + 1 < st.gpus.len() {
                    let c1 = gpu::render_gpu_card(st, &st.gpus[i], left_w, compact_gpu);
                    let c2 = gpu::render_gpu_card(st, &st.gpus[i + 1], right_w, compact_gpu);
                    lines.extend(hstack_cards(&c1, &c2, left_w, right_w, gap));
                    i += 2;
                } else {
                    lines.extend(gpu::render_gpu_card(st, &st.gpus[i], cols, compact_gpu));
                    i += 1;
                }
            }
        } else if !st.gpus.is_empty() {
            for g in st.gpus {
                lines.extend(gpu::render_gpu_card(st, g, cols, true));
            }
        } else {
            lines.extend(draw_card(
                &format!(" {}◇ GPU SILICON{} ", fg(st.theme.muted), RESET),
                "",
                &[format!(
                    "{}No NVIDIA GPUs detected (libnvidia-ml.so.1 unavailable or 0 devices){}",
                    fg(st.theme.muted),
                    RESET
                )],
                cols,
                st.theme.border,
            ));
        }
    }

    if st.metrics.show_flare {
        let remaining = rows.saturating_sub(lines.len() + 2).max(6);
        lines.extend(flare::render_flare_panel(st, cols, remaining));
    }

    while lines.len() < rows.saturating_sub(1) {
        lines.push(String::new());
    }
    lines.truncate(rows.saturating_sub(1));
    lines.push(header::render_footer(st, cols));

    let mut buf = String::with_capacity(cols * rows * 3);
    buf.push_str("\x1b[H");
    for (idx, ln) in lines.iter().enumerate() {
        if idx > 0 {
            buf.push('\n');
        }
        buf.push_str(&pad_ansi(ln, cols));
    }
    buf.push_str("\x1b[J");
    buf
}
