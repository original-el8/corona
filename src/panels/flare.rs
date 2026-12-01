//! Modular Flare inference telemetry panel driven by `MetricsConfig.flare_sections`.

use crate::flare::FlareSnapshot;
use crate::metrics::FlareSection;
use crate::panels::RenderState;
use crate::theme::{lerp_rgb, sample_gradient};
use crate::ui::{
    BOLD, RESET, SPARKS, animated_gradient_text, bg, clip_plain, draw_card, fg, fmt_bytes_gib,
    fmt_compact_int, fmt_num, gradient_text, render_arrow_stream, render_pill,
    render_stacked_kv_bar, render_waveform, visible_len,
};

struct FlareCtx<'a> {
    st: &'a RenderState<'a>,
    fl: &'a FlareSnapshot,
    inner_w: usize,
    max_rows: usize,
    is_busy: bool,
}

pub fn render_flare_panel(st: &RenderState<'_>, width: usize, max_rows: usize) -> Vec<String> {
    let t = st.theme;
    let inner_w = width.saturating_sub(4).max(30);

    let Some(fl) = st.flare else {
        let body = vec![
            format!(
                "{}Scanning local processes & ports for a running Flare server…{}",
                fg(t.subtext),
                RESET
            ),
            format!(
                "{}Auto-detects any `flare run|serve` instance, or pass --url http://host:port{}",
                fg(t.muted),
                RESET
            ),
        ];
        return draw_card(
            &format!(" {}◇ FLARE ENGINE{} ", fg(t.muted), RESET),
            "",
            &body,
            width,
            t.border,
        );
    };

    let model_id = if fl.model.id.is_empty() {
        "Flare Server"
    } else {
        &fl.model.id
    };
    let is_busy = fl.active_reqs > 0
        || fl.live_decode_tps.unwrap_or(0.0) > 1.0
        || fl.live_prefill_tps.unwrap_or(0.0) > 1.0;

    let pulse = 0.5 + 0.5 * ((st.now_s * 4.5) as f32).sin();
    let dot_col = if is_busy {
        lerp_rgb(t.aqua, t.specular, pulse * 0.6)
    } else {
        t.ok
    };
    let clipped_model = clip_plain(model_id, inner_w.saturating_sub(38).max(16));
    let model_text = if is_busy && !st.paused {
        animated_gradient_text(&clipped_model, &t.brand, t.specular, st.now_s, 0.45, true)
    } else {
        gradient_text(&clipped_model, &t.brand, true)
    };
    let arrows = if is_busy && !st.paused {
        format!(" {}", render_arrow_stream(t, t.aqua, st.now_s, 3))
    } else {
        String::new()
    };
    let title = format!(" {}{}✦{} {}{} ", fg(dot_col), BOLD, RESET, model_text, arrows);

    let mut meta = Vec::new();
    if let Some(ctx_len) = fl.model.max_model_len {
        meta.push(format!("ctx {}", fmt_compact_int(ctx_len as f64)));
    }
    if let Some(chunk) = fl.model.prefill_chunk_size {
        meta.push(format!("chunk {}", fmt_compact_int(chunk as f64)));
    }
    meta.push(fl.url.trim_start_matches("http://").to_string());
    let rtag = format!(" {}{}{} ", fg(t.muted), meta.join(" · "), RESET);

    let ctx = FlareCtx {
        st,
        fl,
        inner_w,
        max_rows,
        is_busy,
    };

    let mut body = Vec::new();
    for &section in &st.metrics.flare_sections {
        render_flare_section(&ctx, section, &mut body);
    }

    let bcol = if is_busy {
        let breathe = 0.35 + 0.28 * ((st.now_s * 3.2) as f32).sin().abs();
        lerp_rgb(t.border, t.aqua, breathe)
    } else {
        t.border
    };
    draw_card(&title, &rtag, &body, width, bcol)
}

fn render_flare_section(ctx: &FlareCtx<'_>, section: FlareSection, out: &mut Vec<String>) {
    match section {
        FlareSection::Kpi => push_kpi_rows(ctx, out),
        FlareSection::Wave => push_wave_rows(ctx, out),
        FlareSection::Kv => push_kv_row(ctx, out),
        FlareSection::HostCache => push_host_cache_row(ctx, out),
        FlareSection::Mtp => push_mtp_row(ctx, out),
        FlareSection::Depth => push_depth_row(ctx, out),
        FlareSection::Custom => push_custom_metrics_row(ctx, out),
    }
}

fn push_kpi_rows(ctx: &FlareCtx<'_>, out: &mut Vec<String>) {
    let t = ctx.st.theme;
    let fl = ctx.fl;

    let dec_val = fl.live_decode_tps.unwrap_or(fl.tps_1m);
    let dec_col = if dec_val > 1.0 { t.aqua } else { t.muted };
    let per_req = if fl.active_reqs > 0 && dec_val > 0.0 {
        format!(" ({:.1}/req)", dec_val / fl.active_reqs as f64)
    } else {
        String::new()
    };
    let p_dec = render_pill(
        &format!(
            "{}DEC{} {}{}{} tok/s{}{}{} · 1m {}{}",
            fg(t.subtext),
            RESET,
            fg(dec_col),
            BOLD,
            fmt_num(dec_val),
            RESET,
            fg(t.muted),
            per_req,
            fmt_num(fl.tps_1m),
            RESET
        ),
        if ctx.is_busy { t.hero_bg } else { t.pill_bg },
        ctx.st.caps,
        false,
    );

    let pre_val = fl.live_prefill_tps.unwrap_or(0.0);
    let pre_col = if pre_val > 10.0 { t.amber } else { t.subtext };
    let p_pre = render_pill(
        &format!(
            "{}PRE{} {}{}{} tok/s{} {}tot {}{}",
            fg(t.subtext),
            RESET,
            fg(pre_col),
            BOLD,
            fmt_num(pre_val),
            RESET,
            fg(t.muted),
            fmt_compact_int(fl.prefill_total),
            RESET
        ),
        t.pill_bg,
        ctx.st.caps,
        false,
    );

    let step_txt = fl
        .step_ms
        .map(|ms| format!("{:.1}ms", ms))
        .unwrap_or_else(|| "--".to_string());
    let ttft_txt = match fl.ttft_ms {
        Some(ms) if ms < 1000.0 => format!("{:.0}ms", ms),
        Some(ms) => format!("{:.2}s", ms / 1000.0),
        None => "--".to_string(),
    };
    let p_lat = render_pill(
        &format!(
            "{}STEP{} {}{}{}{} {}·{} {}TTFT{} {}{}{}{}",
            fg(t.subtext),
            RESET,
            fg(t.text),
            BOLD,
            step_txt,
            RESET,
            fg(t.sep),
            RESET,
            fg(t.subtext),
            RESET,
            fg(t.ok),
            BOLD,
            ttft_txt,
            RESET
        ),
        t.pill_bg,
        ctx.st.caps,
        false,
    );

    let conc_f = if fl.max_conc > 0 {
        fl.active_reqs as f32 / fl.max_conc as f32
    } else {
        0.0
    };
    let conc_col = if fl.active_reqs > 0 {
        sample_gradient(&t.usage, conc_f)
    } else {
        t.muted
    };
    let pend = if fl.pending_reqs > 0 {
        format!(" {}+{}q{}", fg(t.amber), fl.pending_reqs, RESET)
    } else {
        String::new()
    };
    let p_req = render_pill(
        &format!(
            "{}REQ{} {}{}{}/{}{}{} {}✓{} ✕{}{}",
            fg(t.subtext),
            RESET,
            fg(conc_col),
            BOLD,
            fl.active_reqs,
            fl.max_conc,
            RESET,
            pend,
            fg(t.muted),
            fl.completed_reqs,
            fl.cancelled_reqs,
            RESET
        ),
        t.pill_bg,
        ctx.st.caps,
        false,
    );

    let kpi_row = format!("{} {} {} {}", p_dec, p_pre, p_lat, p_req);
    if visible_len(&kpi_row) <= ctx.inner_w {
        out.push(kpi_row);
    } else {
        out.push(format!("{} {}", p_dec, p_pre));
        out.push(format!("{} {}", p_lat, p_req));
    }
}

fn push_wave_rows(ctx: &FlareCtx<'_>, out: &mut Vec<String>) {
    let t = ctx.st.theme;
    let fl = ctx.fl;
    let dec_hist: Vec<f32> = ctx.st.flare_decode_hist.iter().map(|&v| v as f32).collect();
    let peak_obs = dec_hist.iter().copied().fold(fl.tps_1m as f32, f32::max);
    let scale = peak_obs.max(100.0);
    let wf_rows = if ctx.max_rows >= 11 { 2 } else { 1 };
    let wf_w = ctx.inner_w.saturating_sub(20).max(14);
    let wave_data = if dec_hist.is_empty() {
        vec![fl.tps_1m as f32]
    } else {
        dec_hist
    };
    for (ri, wl) in render_waveform(t, &wave_data, wf_w, scale, wf_rows)
        .into_iter()
        .enumerate()
    {
        let lbl = if ri == 0 {
            format!(
                "{}{}TOK/S{} {}pk {:>6}{} ",
                fg(t.subtext),
                BOLD,
                RESET,
                fg(t.muted),
                fmt_num(peak_obs as f64),
                RESET
            )
        } else {
            format!(
                "{}gen {:>11}{} ",
                fg(t.muted),
                fmt_compact_int(fl.generated_total),
                RESET
            )
        };
        out.push(format!("{}{}", lbl, wl));
    }
}

fn push_kv_row(ctx: &FlareCtx<'_>, out: &mut Vec<String>) {
    let t = ctx.st.theme;
    let fl = ctx.fl;
    if fl.kv_total <= 0.0 {
        return;
    }
    let a_f = (fl.kv_active / fl.kv_total) as f32;
    let c_f = (fl.kv_cached / fl.kv_total) as f32;
    let kv_bar_w = ctx.inner_w.saturating_sub(58).clamp(12, 32);
    let kv_bar = render_stacked_kv_bar(t, a_f, c_f, kv_bar_w);
    let hit_s = fl
        .cache_hit_rate
        .map(|r| format!("{:.1}%", r * 100.0))
        .unwrap_or_else(|| "--".to_string());
    let hit_col = if fl.cache_hit_rate.unwrap_or(0.0) >= 0.5 {
        t.ok
    } else {
        t.subtext
    };
    out.push(format!(
        "{}{}KV   {} {} {}{}█{}{} {}{}▓{}{}/{}{} · hit {}{}{}{} {}({} reused · {} ckpt){}",
        fg(t.subtext),
        BOLD,
        RESET,
        kv_bar,
        fg(t.amber),
        BOLD,
        fmt_compact_int(fl.kv_active),
        RESET,
        fg(t.ok),
        BOLD,
        fmt_compact_int(fl.kv_cached),
        RESET,
        fg(t.muted),
        fmt_compact_int(fl.kv_total),
        fg(hit_col),
        BOLD,
        hit_s,
        RESET,
        fg(t.muted),
        fmt_compact_int(fl.cache_reused_toks),
        fl.checkpoints,
        RESET
    ));
}

fn push_host_cache_row(ctx: &FlareCtx<'_>, out: &mut Vec<String>) {
    let t = ctx.st.theme;
    let fl = ctx.fl;
    if fl.host_cache_mem_bytes <= 0.0
        && fl.host_cache_disk_bytes <= 0.0
        && fl.host_cache_in_bps <= 0.0
        && fl.host_cache_out_bps <= 0.0
    {
        return;
    }
    let in_mb = fl.host_cache_in_bps / (1024.0 * 1024.0);
    let out_mb = fl.host_cache_out_bps / (1024.0 * 1024.0);
    out.push(format!(
        "{}{}HOST {} {}DRAM {}{} · {}NVMe {}{} · {}↓{:.0} MB/s ↑{:.0} MB/s{}",
        fg(t.subtext),
        BOLD,
        RESET,
        fg(t.aqua),
        fmt_bytes_gib(fl.host_cache_mem_bytes as u64),
        RESET,
        fg(t.blue),
        fmt_bytes_gib(fl.host_cache_disk_bytes as u64),
        RESET,
        fg(t.muted),
        in_mb,
        out_mb,
        RESET
    ));
}

fn push_mtp_row(ctx: &FlareCtx<'_>, out: &mut Vec<String>) {
    let t = ctx.st.theme;
    let fl = ctx.fl;
    if fl.draft_rounds == 0 && fl.mtp_depths.is_empty() {
        return;
    }
    let tps_s = fl
        .mean_toks_per_step
        .map(|v| format!("{:.2} tok/step", v))
        .unwrap_or_else(|| "--".to_string());
    let acc_s = fl
        .mtp_accept_rate
        .map(|v| format!("{:.1}% accept", v * 100.0))
        .unwrap_or_else(|| "--".to_string());
    let g_str = if fl.graphs.is_empty() {
        String::new()
    } else {
        let bits: Vec<String> = fl
            .graphs
            .iter()
            .take(4)
            .map(|(k, v)| format!("{}:{}", k, fmt_compact_int(*v)))
            .collect();
        format!("  {}graphs {}{}", fg(t.muted), bits.join(" · "), RESET)
    };
    out.push(format!(
        "{}{}MTP  {} {}{}{}{} {}·{} {}{}{}{} {}({} rounds){}{}",
        fg(t.subtext),
        BOLD,
        RESET,
        fg(t.violet),
        BOLD,
        tps_s,
        RESET,
        fg(t.sep),
        RESET,
        fg(t.ok),
        BOLD,
        acc_s,
        RESET,
        fg(t.muted),
        fmt_compact_int(fl.draft_rounds as f64),
        RESET,
        g_str
    ));
}

fn push_depth_row(ctx: &FlareCtx<'_>, out: &mut Vec<String>) {
    let t = ctx.st.theme;
    let fl = ctx.fl;
    if fl.mtp_depths.is_empty() {
        return;
    }
    let cells: Vec<String> = fl
        .mtp_depths
        .iter()
        .map(|d| {
            let col = if d.rate >= 0.55 {
                t.ok
            } else if d.rate >= 0.35 {
                t.aqua
            } else if d.rate >= 0.20 {
                t.amber
            } else {
                t.muted
            };
            let idx = ((d.rate * 7.0).round() as usize).min(7);
            let live = if d.live {
                format!("{}·{}", fg(t.specular), RESET)
            } else {
                String::new()
            };
            format!(
                "{}d{}{}{}{}{}{}{}{}{:>2}%{}{}",
                fg(t.muted),
                d.depth,
                RESET,
                bg(t.track_bg),
                fg(col),
                SPARKS[idx],
                RESET,
                fg(col),
                BOLD,
                (d.rate * 100.0).round() as u32,
                RESET,
                live
            )
        })
        .collect();
    out.push(format!("{}DEPTH{} {}", fg(t.muted), RESET, cells.join("  ")));
}

fn push_custom_metrics_row(ctx: &FlareCtx<'_>, out: &mut Vec<String>) {
    let specs = &ctx.st.metrics.custom_metrics;
    if specs.is_empty() {
        return;
    }
    let t = ctx.st.theme;
    let mut parts = Vec::with_capacity(specs.len());
    for spec in specs {
        let val_str = match ctx.fl.raw_metrics.get(&spec.prom_name) {
            Some(&v) => {
                if spec.unit.is_empty() {
                    fmt_num(v)
                } else {
                    format!("{}{}", fmt_num(v), spec.unit)
                }
            }
            None => "--".to_string(),
        };
        parts.push(format!(
            "{}{}{} {}{}{}{}",
            fg(t.muted),
            spec.label,
            RESET,
            fg(t.aqua),
            BOLD,
            val_str,
            RESET
        ));
    }
    let sep = format!(" {}·{} ", fg(t.sep), RESET);
    out.push(format!(
        "{}{}USER {} {}",
        fg(t.subtext),
        BOLD,
        RESET,
        parts.join(&sep)
    ));
}
