//! Modular NVIDIA GPU telemetry card driven by `MetricsConfig.gpu_metrics`.

use crate::metrics::GpuMetric;
use crate::nvml::GpuSample;
use crate::panels::RenderState;
use crate::theme::{Rgb, lerp_rgb, sample_gradient, temp_color};
use crate::ui::{
    BOLD, RESET, animated_gradient_text, clip_plain, draw_card, fg, fmt_bytes_gib, fmt_gib_pair,
    render_gauge, render_waveform, visible_len,
};

struct GpuCardCtx<'a> {
    st: &'a RenderState<'a>,
    g: &'a GpuSample,
    inner_w: usize,
    bar_w: usize,
    compact_rows: bool,
    shimmer: Option<f32>,
}

pub fn render_gpu_card(
    st: &RenderState<'_>,
    g: &GpuSample,
    width: usize,
    compact_rows: bool,
) -> Vec<String> {
    let t = st.theme;
    let util = g.util_gpu.unwrap_or(0.0);
    let util_f = util / 100.0;
    let computing = util >= 10.0;

    let inner_w = width.saturating_sub(4).max(24);
    let bar_w = inner_w.saturating_sub(30).clamp(10, 26);

    let hot_col = if computing {
        sample_gradient(&t.usage, util_f)
    } else {
        t.subtext
    };

    let callsign = if computing && !st.paused {
        let pulse = 0.5 + 0.5 * ((st.now_s * (3.5 + util_f as f64 * 3.5)) as f32).sin();
        let a_ch = if util >= 75.0 { '»' } else { '▸' };
        let a_col = lerp_rgb(hot_col, t.specular, pulse * 0.65);
        let stops: [Rgb; 3] = if util >= 70.0 {
            [t.amber, t.coral, t.crimson]
        } else {
            [t.aqua, t.cyan, t.ok]
        };
        format!(
            "{}{}{} {}{}",
            fg(a_col),
            BOLD,
            a_ch,
            RESET,
            animated_gradient_text(&g.short, &stops, t.specular, st.now_s, 0.55, true)
        )
    } else {
        format!("{}{}{}{}", fg(hot_col), BOLD, g.short, RESET)
    };

    let stripped_name = g.name.strip_prefix("NVIDIA ").unwrap_or(&g.name).trim();
    let sub_str = if stripped_name.eq_ignore_ascii_case(&g.short) {
        format!(" {}GPU {}{}", fg(t.muted), g.index, RESET)
    } else {
        format!(
            " {}{}{}",
            fg(t.muted),
            clip_plain(stripped_name, inner_w.saturating_sub(24).max(8)),
            RESET
        )
    };
    let title = format!(" {}{} ", callsign, sub_str);

    let rtag = if let Some(&thr) = g.throttle.first() {
        let ps = g.pstate.as_deref().unwrap_or("");
        format!(
            " {}{}!{}{} {}{}{} ",
            fg(t.coral),
            BOLD,
            thr,
            RESET,
            fg(t.muted),
            ps,
            RESET
        )
    } else if let Some(ps) = &g.pstate {
        let pc = if ps == "P0" { t.ok } else { t.muted };
        format!(" {}{}{}{} ", fg(pc), BOLD, ps, RESET)
    } else {
        String::new()
    };

    let shimmer = if computing && !st.paused {
        Some(((st.now_s as f32) * (4.0 + util_f * 3.5)).rem_euclid(bar_w as f32 + 5.0))
    } else {
        None
    };

    let ctx = GpuCardCtx {
        st,
        g,
        inner_w,
        bar_w,
        compact_rows,
        shimmer,
    };

    let mut body = Vec::new();
    for &metric in &st.metrics.gpu_metrics {
        render_gpu_metric(&ctx, metric, &mut body);
    }

    let bcol = if computing {
        let breathe = 0.40 + 0.30 * ((st.now_s * 3.6) as f32).sin().abs();
        lerp_rgb(t.border, hot_col, breathe)
    } else {
        t.border
    };
    draw_card(&title, &rtag, &body, width, bcol)
}

fn render_gpu_metric(ctx: &GpuCardCtx<'_>, metric: GpuMetric, out: &mut Vec<String>) {
    match metric {
        GpuMetric::Sm => out.push(row_sm(ctx)),
        GpuMetric::Bw => out.push(row_bw(ctx)),
        GpuMetric::Vram => out.push(row_vram(ctx)),
        GpuMetric::Power => out.push(row_power(ctx)),
        GpuMetric::Hist => push_hist_rows(ctx, out),
        GpuMetric::Procs => out.push(row_procs(ctx)),
    }
}

fn row_sm(ctx: &GpuCardCtx<'_>) -> String {
    let t = ctx.st.theme;
    let util = ctx.g.util_gpu.unwrap_or(0.0);
    let util_f = util / 100.0;
    let sm_bar = render_gauge(t, util_f, ctx.bar_w, ctx.shimmer);
    let sm_col = sample_gradient(&t.usage, util_f);
    let sm_clk = match (ctx.g.sm_clk_mhz, ctx.g.sm_max_mhz) {
        (Some(c), Some(m)) => format!("{}/{} MHz", c, m),
        (Some(c), None) => format!("{} MHz", c),
        _ => String::new(),
    };
    format!(
        "{}{}SM  {} {} {}{}{:>3.0}%{}  {}{}{}",
        fg(t.subtext),
        BOLD,
        RESET,
        sm_bar,
        fg(sm_col),
        BOLD,
        util,
        RESET,
        fg(t.muted),
        sm_clk,
        RESET
    )
}

fn row_bw(ctx: &GpuCardCtx<'_>) -> String {
    let t = ctx.st.theme;
    let mem_bw = ctx.g.util_mem_bw.unwrap_or(0.0);
    let mem_bw_f = mem_bw / 100.0;
    let bw_bar = render_gauge(t, mem_bw_f, ctx.bar_w, None);
    let bw_col = sample_gradient(&t.usage, mem_bw_f);
    let mem_clk = match (ctx.g.mem_clk_mhz, ctx.g.mem_max_mhz) {
        (Some(c), Some(m)) => format!("{}/{} MHz", c, m),
        (Some(c), None) => format!("{} MHz", c),
        _ => String::new(),
    };
    format!(
        "{}{}BW  {} {} {}{}{:>3.0}%{}  {}{}{}",
        fg(t.subtext),
        BOLD,
        RESET,
        bw_bar,
        fg(bw_col),
        BOLD,
        mem_bw,
        RESET,
        fg(t.muted),
        mem_clk,
        RESET
    )
}

fn row_vram(ctx: &GpuCardCtx<'_>) -> String {
    let t = ctx.st.theme;
    let has_vram = ctx.g.mem_used.is_some() && ctx.g.mem_total.is_some_and(|m| m > 0);
    if !has_vram {
        return format!(
            "{}{}VRAM{} {}unified system memory{}",
            fg(t.subtext),
            BOLD,
            RESET,
            fg(t.muted),
            RESET
        );
    }
    let used = ctx.g.mem_used.unwrap();
    let total = ctx.g.mem_total.unwrap();
    let vram_f = used as f32 / total as f32;
    let vr_bar = render_gauge(t, vram_f, ctx.bar_w, ctx.shimmer);
    let vr_col = sample_gradient(&t.usage, vram_f);
    let (us, ts) = fmt_gib_pair(used, total);
    format!(
        "{}{}VRAM{} {} {}{}{:>3.0}%{}  {}{}{}{}/{}{}{}",
        fg(t.subtext),
        BOLD,
        RESET,
        vr_bar,
        fg(vr_col),
        BOLD,
        vram_f * 100.0,
        RESET,
        fg(vr_col),
        BOLD,
        us,
        RESET,
        fg(t.muted),
        ts,
        RESET
    )
}

fn row_power(ctx: &GpuCardCtx<'_>) -> String {
    let t = ctx.st.theme;
    let pwr = ctx.g.power_w.unwrap_or(0.0);
    let pwr_lim = ctx.g.power_limit_w.unwrap_or(0.0);
    let pwr_f = if pwr_lim > 0.0 { pwr / pwr_lim } else { 0.0 };

    let pw_bar = render_gauge(t, pwr_f, ctx.bar_w, None);
    let pw_col = sample_gradient(&t.usage, pwr_f);
    let lim_str = if pwr_lim > 0.0 {
        format!("/{}W", pwr_lim.round() as u32)
    } else {
        "W".to_string()
    };
    let temp_str = if let Some(tc) = ctx.g.temp_c {
        let col = temp_color(t, tc as f32);
        let hot = if tc >= 83 {
            format!("{}{}!{}", fg(t.crimson), BOLD, RESET)
        } else {
            String::new()
        };
        format!("  {}{}{}°C{}{}", fg(col), BOLD, tc, RESET, hot)
    } else {
        String::new()
    };

    let mut row = format!(
        "{}{}PWR {} {} {}{}{:>4}{}{}{}{}{}",
        fg(t.subtext),
        BOLD,
        RESET,
        pw_bar,
        fg(pw_col),
        BOLD,
        pwr.round() as u32,
        RESET,
        fg(t.muted),
        lim_str,
        RESET,
        temp_str
    );

    let mut extras = Vec::new();
    if let Some(fan) = ctx.g.fan_pct {
        extras.push(format!("fan {}%", fan));
    }
    let tx_mb = ctx.g.pcie_tx_kbs.unwrap_or(0) as f32 / 1024.0;
    let rx_mb = ctx.g.pcie_rx_kbs.unwrap_or(0) as f32 / 1024.0;
    if tx_mb >= 5.0 || rx_mb >= 5.0 {
        extras.push(format!("PCIe ↑{:.0} ↓{:.0}M", tx_mb, rx_mb));
    }
    for bit in extras {
        let cand = format!("{}  {}{}{}", row, fg(t.muted), bit, RESET);
        if visible_len(&cand) <= ctx.inner_w {
            row = cand;
        }
    }
    row
}

fn push_hist_rows(ctx: &GpuCardCtx<'_>, out: &mut Vec<String>) {
    let t = ctx.st.theme;
    let util = ctx.g.util_gpu.unwrap_or(0.0);
    let wave_rows = if ctx.compact_rows { 1 } else { 2 };
    let wave_w = ctx.inner_w.saturating_sub(6).max(10);
    let hist_vec: Vec<f32> = ctx
        .st
        .gpu_util_hist
        .get(&ctx.g.index)
        .map(|d| d.iter().copied().collect())
        .unwrap_or_else(|| vec![util]);
    for (ri, wl) in render_waveform(t, &hist_vec, wave_w, 100.0, wave_rows)
        .into_iter()
        .enumerate()
    {
        let lbl = if ri == 0 {
            format!("{}HIST{} ", fg(t.muted), RESET)
        } else {
            "     ".to_string()
        };
        out.push(format!("{}{}", lbl, wl));
    }
}

fn row_procs(ctx: &GpuCardCtx<'_>) -> String {
    let t = ctx.st.theme;
    if ctx.g.procs.is_empty() {
        return format!("{}◇ idle — no active compute processes{}", fg(t.muted), RESET);
    }
    let parts: Vec<String> = ctx
        .g
        .procs
        .iter()
        .take(2)
        .map(|p| {
            let is_flare = p.name.to_ascii_lowercase().contains("flare");
            let pcol = if is_flare { t.aqua } else { t.text };
            format!(
                "{}{}▸ {}{} {}({}) {}{}",
                fg(pcol),
                BOLD,
                p.name,
                RESET,
                fg(t.muted),
                p.pid,
                fmt_bytes_gib(p.used_bytes),
                RESET
            )
        })
        .collect();
    parts.join("  ")
}
