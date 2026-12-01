//! 24-bit TrueColor pill-deck renderer with animated gradients, specular gauges, and waveforms.

use std::collections::{HashMap, VecDeque};
use std::f32::consts::FRAC_PI_2;
use std::fmt::Write as _;

use crate::flare::FlareSnapshot;
use crate::nvml::GpuSample;
use crate::sys::HostSample;
use crate::theme::{CapStyle, Rgb, Theme, lerp_rgb, sample_gradient, temp_color};

pub const RESET: &str = "\x1b[0m";
pub const BOLD: &str = "\x1b[1m";

const BLOCKS: [char; 9] = [' ', '▏', '▎', '▍', '▌', '▋', '▊', '▉', '█'];
const SPARKS: [char; 8] = ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];
const STAR_FRAMES: [char; 8] = ['✦', '✧', '✶', '✷', '✸', '✷', '✶', '✧'];

pub struct RenderState<'a> {
    pub theme: &'a Theme,
    pub caps: CapStyle,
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

pub fn fg(rgb: Rgb) -> String {
    format!("\x1b[38;2;{};{};{}m", rgb.0, rgb.1, rgb.2)
}

pub fn bg(rgb: Rgb) -> String {
    format!("\x1b[48;2;{};{};{}m", rgb.0, rgb.1, rgb.2)
}

fn push_fg(out: &mut String, rgb: Rgb) {
    let _ = write!(out, "\x1b[38;2;{};{};{}m", rgb.0, rgb.1, rgb.2);
}

fn push_bg(out: &mut String, rgb: Rgb) {
    let _ = write!(out, "\x1b[48;2;{};{};{}m", rgb.0, rgb.1, rgb.2);
}

/// Column width of an ANSI-styled string, stripping CSI SGR sequences.
pub fn visible_len(s: &str) -> usize {
    let bytes = s.as_bytes();
    let mut i = 0;
    let mut width = 0;
    while i < bytes.len() {
        if bytes[i] == 0x1b && i + 1 < bytes.len() && bytes[i + 1] == b'[' {
            i += 2;
            while i < bytes.len() && bytes[i] != b'm' {
                i += 1;
            }
            if i < bytes.len() {
                i += 1;
            }
            continue;
        }
        if let Some(ch) = s[i..].chars().next() {
            width += char_width(ch);
            i += ch.len_utf8();
        } else {
            break;
        }
    }
    width
}

fn char_width(ch: char) -> usize {
    let cp = ch as u32;
    if cp == 0 || (0x0300..=0x036F).contains(&cp) {
        0
    } else if (0x1100..=0x115F).contains(&cp)
        || (0x2E80..=0xA4CF).contains(&cp)
        || (0xAC00..=0xD7A3).contains(&cp)
        || (0xF900..=0xFAFF).contains(&cp)
        || (0xFE10..=0xFE6F).contains(&cp)
        || (0xFF00..=0xFF60).contains(&cp)
        || (0x1F300..=0x1FAFF).contains(&cp)
    {
        2
    } else {
        1
    }
}

pub fn pad_ansi(text: &str, width: usize) -> String {
    let v = visible_len(text);
    if v == width {
        return text.to_string();
    }
    if v < width {
        let mut out = String::with_capacity(text.len() + (width - v));
        out.push_str(text);
        for _ in 0..(width - v) {
            out.push(' ');
        }
        return out;
    }

    let mut out = String::with_capacity(text.len());
    let bytes = text.as_bytes();
    let mut i = 0;
    let mut cur = 0;
    while i < bytes.len() && cur < width {
        if bytes[i] == 0x1b && i + 1 < bytes.len() && bytes[i + 1] == b'[' {
            let start = i;
            i += 2;
            while i < bytes.len() && bytes[i] != b'm' {
                i += 1;
            }
            if i < bytes.len() {
                i += 1;
            }
            out.push_str(&text[start..i]);
            continue;
        }
        if let Some(ch) = text[i..].chars().next() {
            let cw = char_width(ch);
            if cur + cw > width {
                break;
            }
            out.push(ch);
            cur += cw;
            i += ch.len_utf8();
        } else {
            break;
        }
    }
    out.push_str(RESET);
    for _ in cur..width {
        out.push(' ');
    }
    out
}

fn clip_plain(text: &str, max_w: usize) -> String {
    if max_w == 0 {
        return String::new();
    }
    let count = text.chars().count();
    if count <= max_w {
        return text.to_string();
    }
    if max_w == 1 {
        return text.chars().take(1).collect();
    }
    let mut s: String = text.chars().take(max_w - 1).collect();
    s.push('…');
    s
}

fn sample_loop(stops: &[Rgb], phase: f32) -> Rgb {
    let m = stops.len();
    let p = phase.rem_euclid(1.0) * (m as f32);
    let i0 = (p as usize) % m;
    let i1 = (i0 + 1) % m;
    lerp_rgb(stops[i0], stops[i1], p.fract())
}

fn gradient_text(text: &str, stops: &[Rgb], bold: bool) -> String {
    let chars: Vec<char> = text.chars().collect();
    if chars.is_empty() {
        return String::new();
    }
    let n = (chars.len().saturating_sub(1)).max(1) as f32;
    let m = (stops.len().saturating_sub(1)).max(1) as f32;
    let mut out = String::with_capacity(text.len() * 20);
    if bold {
        out.push_str(BOLD);
    }
    for (idx, ch) in chars.iter().enumerate() {
        let pos = (idx as f32 / n) * m;
        let i0 = (pos as usize).min(stops.len().saturating_sub(2));
        let col = lerp_rgb(stops[i0], stops[i0 + 1], pos - (i0 as f32));
        push_fg(&mut out, col);
        out.push(*ch);
    }
    out.push_str(RESET);
    out
}

fn animated_gradient_text(
    text: &str,
    stops: &[Rgb],
    specular: Rgb,
    now_s: f64,
    speed: f32,
    glint: bool,
) -> String {
    let chars: Vec<char> = text.chars().collect();
    if chars.is_empty() {
        return String::new();
    }
    let n = chars.len() as f32;
    let cycle = n + 5.0;
    let glint_pos = ((now_s as f32) * 4.2).rem_euclid(cycle);

    let mut out = String::with_capacity(text.len() * 22);
    out.push_str(BOLD);
    for (idx, ch) in chars.iter().enumerate() {
        let phase = (idx as f32 / (n * 1.15).max(1.0)) - (now_s as f32 * speed);
        let mut col = sample_loop(stops, phase);
        if glint {
            let dist = ((idx as f32) - glint_pos).abs();
            if dist < 1.4 {
                let boost = ((dist / 1.4) * FRAC_PI_2).cos().powi(2);
                col = lerp_rgb(col, specular, boost * 0.84);
            }
        }
        push_fg(&mut out, col);
        out.push(*ch);
    }
    out.push_str(RESET);
    out
}

fn render_arrow_stream(theme: &Theme, accent: Rgb, now_s: f64, count: usize) -> String {
    let active_idx = ((now_s * 5.0) as usize) % count;
    let trail_idx = (active_idx + count - 1) % count;
    let pulse = 0.5 + 0.5 * ((now_s * 6.5) as f32).sin();

    let mut out = String::with_capacity(count * 24);
    for i in 0..count {
        if i == active_idx {
            let col = lerp_rgb(accent, theme.specular, 0.55 + 0.30 * pulse);
            out.push_str(BOLD);
            push_fg(&mut out, col);
            out.push('▸');
            out.push_str(RESET);
        } else if i == trail_idx {
            let col = lerp_rgb(theme.subtext, accent, 0.85);
            push_fg(&mut out, col);
            out.push('›');
            out.push_str(RESET);
        } else {
            let col = lerp_rgb(theme.border, accent, 0.30);
            push_fg(&mut out, col);
            out.push('›');
            out.push_str(RESET);
        }
    }
    out
}

fn render_pill(content: &str, surface: Rgb, caps: CapStyle, tight: bool) -> String {
    let (cl, cr) = caps.caps();
    let bg_seq = bg(surface);
    let body = content.replace(RESET, &format!("{}{}", RESET, bg_seq));
    let pad = if tight { "" } else { " " };
    format!(
        "{}{}{}{}{}{}{}{}{}{}{}",
        fg(surface),
        cl,
        RESET,
        bg_seq,
        pad,
        body,
        pad,
        RESET,
        fg(surface),
        cr,
        RESET
    )
}

fn render_gauge(theme: &Theme, used_frac: f32, width: usize, shimmer_pos: Option<f32>) -> String {
    let frac = used_frac.clamp(0.0, 1.0);
    let exact = frac * (width as f32);
    let mut full = exact.floor() as usize;
    let mut rem = ((exact - (full as f32)) * 8.0).round() as usize;
    if rem == 8 {
        full += 1;
        rem = 0;
    }

    let mut out = String::with_capacity(width * 24);
    push_bg(&mut out, theme.track_bg);
    for i in 0..width {
        let pos_t = (i as f32 + 0.5) / (width as f32);
        let color_t = (frac * 0.82).max(pos_t * frac);
        let mut col = sample_gradient(&theme.usage, color_t);

        let filled = i < full || (i == full && rem > 0);
        if filled && let Some(sp) = shimmer_pos {
            let dist = ((i as f32) - sp).abs();
            if dist < 1.35 {
                let boost = ((dist / 1.35) * FRAC_PI_2).cos().powi(2);
                col = lerp_rgb(col, theme.specular, boost * 0.55);
            }
        }

        if i < full {
            push_fg(&mut out, col);
            out.push('█');
        } else if i == full && rem > 0 {
            push_fg(&mut out, col);
            out.push(BLOCKS[rem]);
        } else {
            out.push(' ');
        }
    }
    out.push_str(RESET);
    out
}

fn render_stacked_kv_bar(theme: &Theme, active_frac: f32, cached_frac: f32, width: usize) -> String {
    let width = width.max(4);
    let a_cells = ((active_frac * width as f32).round() as usize).min(width);
    let c_cells = ((cached_frac * width as f32).round() as usize).min(width - a_cells);
    let f_cells = width.saturating_sub(a_cells + c_cells);

    let a_col = if active_frac + cached_frac < 0.85 {
        theme.amber
    } else {
        theme.coral
    };
    let mut out = String::with_capacity(width * 8);
    push_bg(&mut out, theme.track_bg);
    if a_cells > 0 {
        push_fg(&mut out, a_col);
        for _ in 0..a_cells {
            out.push('█');
        }
    }
    if c_cells > 0 {
        push_fg(&mut out, theme.ok);
        for _ in 0..c_cells {
            out.push('▓');
        }
    }
    for _ in 0..f_cells {
        out.push(' ');
    }
    out.push_str(RESET);
    out
}

fn render_waveform(
    theme: &Theme,
    samples: &[f32],
    width: usize,
    max_val: f32,
    rows: usize,
) -> Vec<String> {
    let width = width.max(6);
    let start = samples.len().saturating_sub(width);
    let tail = &samples[start..];
    let pad = width - tail.len();
    let scale = max_val.max(1e-6);

    let mut out_rows = Vec::with_capacity(rows);
    for r in 0..rows {
        let low = (rows - 1 - r) as f32 / rows as f32;
        let high = (rows - r) as f32 / rows as f32;
        let mut line = String::with_capacity(width * 20);
        push_bg(&mut line, theme.track_bg);
        if pad > 0 {
            push_fg(&mut line, theme.border);
            let ch = if r == rows - 1 { '·' } else { ' ' };
            for _ in 0..pad {
                line.push(ch);
            }
        }
        for &val in tail {
            let frac = (val / scale).clamp(0.0, 1.0);
            if frac <= low {
                if r == rows - 1 {
                    push_fg(&mut line, theme.idle_bar);
                    line.push('▁');
                } else {
                    line.push(' ');
                }
            } else if frac >= high {
                push_fg(&mut line, sample_gradient(&theme.usage, frac));
                line.push('█');
            } else {
                let local = (frac - low) / (high - low);
                let idx = ((local * 7.0).round() as usize).min(7);
                push_fg(&mut line, sample_gradient(&theme.usage, frac));
                line.push(SPARKS[idx]);
            }
        }
        line.push_str(RESET);
        out_rows.push(line);
    }
    out_rows
}

fn draw_card(
    title: &str,
    right_tag: &str,
    body: &[String],
    width: usize,
    border_col: Rgb,
) -> Vec<String> {
    let inner_w = width.saturating_sub(4).max(8);
    let tv = visible_len(title);
    let rv = visible_len(right_tag);
    let extra = if right_tag.is_empty() { 1 } else { 2 };
    let dashes = width.saturating_sub(2 + tv + rv + extra).max(1);

    let bc = fg(border_col);
    let top = format!(
        "{}╭─{}{}{}{}{}{}{}╮{}",
        bc,
        RESET,
        title,
        bc,
        "─".repeat(dashes),
        RESET,
        right_tag,
        if right_tag.is_empty() {
            bc.clone()
        } else {
            format!("{}─", bc)
        },
        RESET
    );

    let mut lines = Vec::with_capacity(body.len() + 2);
    lines.push(top);
    for ln in body {
        lines.push(format!(
            "{}│{} {} {}│{}",
            bc,
            RESET,
            pad_ansi(ln, inner_w),
            bc,
            RESET
        ));
    }
    lines.push(format!("{}╰{}╯{}", bc, "─".repeat(width.saturating_sub(2)), RESET));
    lines
}

fn hstack_cards(left: &[String], right: &[String], left_w: usize, right_w: usize, gap: usize) -> Vec<String> {
    let max_h = left.len().max(right.len());
    let spacer = " ".repeat(gap);
    let mut out = Vec::with_capacity(max_h);
    for i in 0..max_h {
        let l = left
            .get(i)
            .cloned()
            .unwrap_or_else(|| " ".repeat(left_w));
        let r = right
            .get(i)
            .cloned()
            .unwrap_or_else(|| " ".repeat(right_w));
        out.push(format!("{}{}{}", l, spacer, r));
    }
    out
}

fn fmt_gib_pair(used: u64, total: u64) -> (String, String) {
    const GIB: f64 = 1024.0 * 1024.0 * 1024.0;
    let ug = (used as f64) / GIB;
    let tg = (total as f64) / GIB;
    let tot_s = if tg >= 10.0 {
        format!("{:.0}G", tg)
    } else {
        format!("{:.1}G", tg)
    };
    let used_s = if ug < 0.05 {
        "0".to_string()
    } else if ug < 10.0 {
        format!("{:.1}", ug)
    } else {
        format!("{:.0}", ug)
    };
    (used_s, tot_s)
}

fn fmt_bytes_gib(b: u64) -> String {
    let g = (b as f64) / (1024.0 * 1024.0 * 1024.0);
    if g >= 100.0 {
        format!("{:.0}G", g)
    } else if g >= 10.0 {
        format!("{:.1}G", g)
    } else if g >= 0.1 {
        format!("{:.2}G", g)
    } else {
        format!("{:.0}M", (b as f64) / (1024.0 * 1024.0))
    }
}

fn fmt_watts(w: f32) -> String {
    if w >= 2000.0 {
        format!("{:.1}kW", w / 1000.0)
    } else if w >= 1000.0 {
        format!("{:.2}kW", w / 1000.0)
    } else {
        format!("{}W", w.round() as u32)
    }
}

fn fmt_num(v: f64) -> String {
    if !v.is_finite() {
        return "--".to_string();
    }
    let a = v.abs();
    if a >= 1_000_000.0 {
        format!("{:.2}M", v / 1_000_000.0)
    } else if a >= 10_000.0 {
        format!("{:.1}k", v / 1_000.0)
    } else if a >= 1_000.0 {
        format!("{:.2}k", v / 1_000.0)
    } else if a >= 100.0 {
        format!("{:.0}", v)
    } else if a >= 10.0 {
        format!("{:.1}", v)
    } else if (v - v.round()).abs() < 0.05 {
        format!("{:.0}", v)
    } else {
        format!("{:.1}", v)
    }
}

fn fmt_compact_int(v: f64) -> String {
    if !v.is_finite() {
        return "--".to_string();
    }
    if v >= 1_000_000.0 {
        format!("{:.2}M", v / 1_000_000.0)
    } else if v >= 10_000.0 {
        format!("{:.1}k", v / 1_000.0)
    } else if v >= 1_000.0 {
        format!("{:.2}k", v / 1_000.0)
    } else {
        format!("{}", v.round() as i64)
    }
}

fn fmt_uptime(sec: Option<f64>) -> String {
    let Some(s) = sec.filter(|&v| v >= 0.0) else {
        return "--".to_string();
    };
    let s = s as u64;
    let (d, rem) = (s / 86400, s % 86400);
    let (h, rem) = (rem / 3600, rem % 3600);
    let (m, sec_r) = (rem / 60, rem % 60);
    if d > 0 {
        format!("{}d{}h", d, h)
    } else if h > 0 {
        format!("{}h{:02}m", h, m)
    } else if m > 0 {
        format!("{}m{:02}s", m, sec_r)
    } else {
        format!("{}s", sec_r)
    }
}

fn render_header(st: &RenderState<'_>, cols: usize) -> String {
    let t = st.theme;
    let any_gpu_hot = st.gpus.iter().any(|g| g.util_gpu.unwrap_or(0.0) >= 10.0);
    let flare_busy = st.flare.is_some_and(|f| {
        f.active_reqs > 0 || f.live_decode_tps.unwrap_or(0.0) > 1.0
    });
    let alive = !st.paused && (any_gpu_hot || flare_busy);

    let star = if st.paused {
        '◇'
    } else {
        STAR_FRAMES[((st.now_s * 4.5) as usize) % STAR_FRAMES.len()]
    };
    let star_col = if alive {
        lerp_rgb(t.aqua, t.specular, 0.5 + 0.5 * ((st.now_s * 5.0) as f32).sin())
    } else {
        t.aqua
    };
    let brand_word = if alive {
        animated_gradient_text("CORONA", &t.brand, t.specular, st.now_s, 0.50, true)
    } else {
        gradient_text("CORONA", &t.brand, true)
    };
    let brand_arrows = if alive {
        format!(" {}", render_arrow_stream(t, t.aqua, st.now_s, 3))
    } else {
        String::new()
    };
    let hero_pill = render_pill(
        &format!(
            "{}{}{}{} {}{}",
            fg(star_col),
            BOLD,
            star,
            RESET,
            brand_word,
            brand_arrows
        ),
        t.hero_bg,
        st.caps,
        false,
    );

    let hex = if alive && ((st.now_s * 2.5) as usize).is_multiple_of(2) {
        '⬢'
    } else {
        '⬡'
    };
    let host_pill = render_pill(
        &gradient_text(&format!("{} {}", hex, st.host), &t.silicon, true),
        t.pill_bg,
        st.caps,
        false,
    );

    let hs = st.host_sample;
    let c_col = sample_gradient(&t.usage, hs.cpu_pct / 100.0);
    let mut sys_body = format!(
        "{}CPU{} {}{}{:.0}%{}",
        fg(t.subtext),
        RESET,
        fg(c_col),
        BOLD,
        hs.cpu_pct,
        RESET
    );
    if let Some(ct) = hs.cpu_temp_c
        && (cols >= 115 || ct >= 75.0)
    {
        let tc = temp_color(t, ct);
        let _ = write!(sys_body, " {}{:.0}°{}", fg(tc), ct, RESET);
    }
    if hs.mem_total_bytes > 0 {
        let (us, ts) = fmt_gib_pair(hs.mem_used_bytes, hs.mem_total_bytes);
        let mf = hs.mem_used_bytes as f32 / hs.mem_total_bytes as f32;
        let m_col = sample_gradient(&t.usage, mf);
        let _ = write!(
            sys_body,
            " {}·{} {}RAM{} {}{}{}{}{}/{}",
            fg(t.sep),
            RESET,
            fg(t.subtext),
            RESET,
            fg(m_col),
            BOLD,
            us,
            RESET,
            fg(t.muted),
            ts
        );
        sys_body.push_str(RESET);
    }
    let gpu_pwr: f32 = st.gpus.iter().filter_map(|g| g.power_w).sum();
    let tot_pwr = gpu_pwr + hs.host_power_w.unwrap_or(0.0);
    if tot_pwr > 0.0 {
        let base_p = if tot_pwr >= 900.0 { t.coral } else { t.amber };
        let bolt_col = if alive || tot_pwr >= 400.0 {
            lerp_rgb(base_p, t.specular, 0.35 + 0.35 * ((st.now_s * 4.8) as f32).sin())
        } else {
            base_p
        };
        let _ = write!(
            sys_body,
            " {}·{} {}{}↯ {}{}",
            fg(t.sep),
            RESET,
            fg(bolt_col),
            BOLD,
            fmt_watts(tot_pwr),
            RESET
        );
    }
    let sys_pill = render_pill(&sys_body, t.pill_bg, st.caps, false);

    let flare_pill = if let Some(fl) = st.flare {
        let port = fl.url.rsplit(':').next().unwrap_or("");
        let pulse = 0.5 + 0.5 * ((st.now_s * 4.5) as f32).sin();
        let dot_col = lerp_rgb(t.ok, t.specular, pulse * 0.5);
        let multi = if fl.endpoint_count > 1 {
            format!(
                " {}[{}/{}]{}",
                fg(t.muted),
                fl.endpoint_idx + 1,
                fl.endpoint_count,
                RESET
            )
        } else {
            String::new()
        };
        let up = fmt_uptime(fl.uptime_s);
        render_pill(
            &format!(
                "{}{}●{} {}{}FLARE{} {}:{}{} {}{}{}",
                fg(dot_col),
                BOLD,
                RESET,
                fg(t.text),
                BOLD,
                RESET,
                fg(t.aqua),
                port,
                RESET,
                multi,
                fg(t.muted),
                up
            ),
            t.hero_bg,
            st.caps,
            false,
        )
    } else {
        render_pill(&format!("{}◇ NO FLARE{}", fg(t.muted), RESET), t.pill_bg, st.caps, false)
    };

    let state_pill = if st.paused {
        render_pill(
            &format!("{}{}❚❚ PAUSED{}", fg(t.amber), BOLD, RESET),
            t.hero_bg,
            st.caps,
            false,
        )
    } else {
        render_pill(&format!("{}{}{}", fg(t.muted), t.name, RESET), t.pill_bg, st.caps, false)
    };

    let mut left = format!("{} {} {}", hero_pill, host_pill, sys_pill);
    let right = format!("{} {}", flare_pill, state_pill);
    let mut gap = cols as isize - visible_len(&left) as isize - visible_len(&right) as isize;
    if gap < 1 {
        left = format!("{} {}", hero_pill, sys_pill);
        gap = (cols as isize - visible_len(&left) as isize - visible_len(&right) as isize).max(1);
    }
    format!("{}{}{}", left, " ".repeat(gap as usize), right)
}

fn render_gpu_card(st: &RenderState<'_>, g: &GpuSample, width: usize, compact_rows: bool) -> Vec<String> {
    let t = st.theme;
    let util = g.util_gpu.unwrap_or(0.0);
    let util_f = util / 100.0;
    let mem_bw = g.util_mem_bw.unwrap_or(0.0);
    let mem_bw_f = mem_bw / 100.0;
    let has_vram = g.mem_used.is_some() && g.mem_total.is_some_and(|m| m > 0);
    let vram_f = if has_vram {
        g.mem_used.unwrap() as f32 / g.mem_total.unwrap() as f32
    } else {
        0.0
    };
    let pwr = g.power_w.unwrap_or(0.0);
    let pwr_lim = g.power_limit_w.unwrap_or(0.0);
    let pwr_f = if pwr_lim > 0.0 { pwr / pwr_lim } else { 0.0 };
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

    // Row 1: SM Compute + Clock
    let sm_bar = render_gauge(t, util_f, bar_w, shimmer);
    let sm_col = sample_gradient(&t.usage, util_f);
    let sm_clk = match (g.sm_clk_mhz, g.sm_max_mhz) {
        (Some(c), Some(m)) => format!("{}/{} MHz", c, m),
        (Some(c), None) => format!("{} MHz", c),
        _ => String::new(),
    };
    let row_sm = format!(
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
    );

    // Row 2: Memory BW + Memory Clock
    let bw_bar = render_gauge(t, mem_bw_f, bar_w, None);
    let bw_col = sample_gradient(&t.usage, mem_bw_f);
    let mem_clk = match (g.mem_clk_mhz, g.mem_max_mhz) {
        (Some(c), Some(m)) => format!("{}/{} MHz", c, m),
        (Some(c), None) => format!("{} MHz", c),
        _ => String::new(),
    };
    let row_bw = format!(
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
    );

    // Row 3: VRAM Allocation
    let row_vr = if has_vram {
        let vr_bar = render_gauge(t, vram_f, bar_w, shimmer);
        let vr_col = sample_gradient(&t.usage, vram_f);
        let (us, ts) = fmt_gib_pair(g.mem_used.unwrap(), g.mem_total.unwrap());
        format!(
            "{}{}VRAM{} {} {}{}{:>3.0}%{}  {}{}{}{}/{}{}",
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
            ts
        ) + RESET
    } else {
        format!(
            "{}{}VRAM{} {}unified system memory{}",
            fg(t.subtext),
            BOLD,
            RESET,
            fg(t.muted),
            RESET
        )
    };

    // Row 4: Power + Temp + Fan / PCIe (fits cleanly without clipping)
    let pw_bar = render_gauge(t, pwr_f, bar_w, None);
    let pw_col = sample_gradient(&t.usage, pwr_f);
    let lim_str = if pwr_lim > 0.0 {
        format!("/{}W", pwr_lim.round() as u32)
    } else {
        "W".to_string()
    };
    let temp_str = if let Some(tc) = g.temp_c {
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
    let mut row_pw = format!(
        "{}{}PWR {} {} {}{}{:>4}{} {}{}{}{}",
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
    // Remove extra space before /limW
    row_pw = row_pw.replacen(&format!("{} {}", RESET, fg(t.muted)), &format!("{}{}", RESET, fg(t.muted)), 1);

    let mut extras = Vec::new();
    if let Some(fan) = g.fan_pct {
        extras.push(format!("fan {}%", fan));
    }
    let tx_mb = g.pcie_tx_kbs.unwrap_or(0) as f32 / 1024.0;
    let rx_mb = g.pcie_rx_kbs.unwrap_or(0) as f32 / 1024.0;
    if tx_mb >= 5.0 || rx_mb >= 5.0 {
        extras.push(format!("PCIe ↑{:.0} ↓{:.0}M", tx_mb, rx_mb));
    }
    for bit in extras {
        let cand = format!("{}  {}{}{}", row_pw, fg(t.muted), bit, RESET);
        if visible_len(&cand) <= inner_w {
            row_pw = cand;
        }
    }

    let mut body = vec![row_sm, row_bw, row_vr, row_pw];

    // Scrolling SM compute waveform
    let wave_rows = if compact_rows { 1 } else { 2 };
    let wave_w = inner_w.saturating_sub(6).max(10);
    let hist_vec: Vec<f32> = st
        .gpu_util_hist
        .get(&g.index)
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
        body.push(format!("{}{}", lbl, wl));
    }

    // Active compute processes
    if g.procs.is_empty() {
        body.push(format!("{}◇ idle — no active compute processes{}", fg(t.muted), RESET));
    } else {
        let parts: Vec<String> = g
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
        body.push(parts.join("  "));
    }

    let bcol = if computing {
        let breathe = 0.40 + 0.30 * ((st.now_s * 3.6) as f32).sin().abs();
        lerp_rgb(t.border, hot_col, breathe)
    } else {
        t.border
    };
    draw_card(&title, &rtag, &body, width, bcol)
}

fn render_flare_panel(st: &RenderState<'_>, width: usize, max_rows: usize) -> Vec<String> {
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
    if let Some(ctx) = fl.model.max_model_len {
        meta.push(format!("ctx {}", fmt_compact_int(ctx as f64)));
    }
    if let Some(chunk) = fl.model.prefill_chunk_size {
        meta.push(format!("chunk {}", fmt_compact_int(chunk as f64)));
    }
    meta.push(fl.url.trim_start_matches("http://").to_string());
    let rtag = format!(" {}{}{} ", fg(t.muted), meta.join(" · "), RESET);

    let mut body = Vec::new();

    // Row 1: Headline KPI pills
    let dec_val = fl.live_decode_tps.unwrap_or(fl.tps_1m);
    let dec_col = if dec_val > 1.0 { t.aqua } else { t.muted };
    let per_req = if fl.active_reqs > 0 && dec_val > 0.0 {
        format!(" ({:.1}/req)", dec_val / fl.active_reqs as f64)
    } else {
        String::new()
    };
    let p_dec = render_pill(
        &format!(
            "{}DEC{} {}{}{} tok/s{}{} · 1m {}{}",
            fg(t.subtext),
            RESET,
            fg(dec_col),
            BOLD,
            fmt_num(dec_val),
            RESET,
            fg(t.muted),
            fmt_num(fl.tps_1m),
            RESET
        )
        .replacen(
            &format!("{}{} · 1m", RESET, fg(t.muted)),
            &format!("{}{}{} · 1m", RESET, fg(t.muted), per_req),
            1,
        ),
        if is_busy { t.hero_bg } else { t.pill_bg },
        st.caps,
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
        st.caps,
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
        st.caps,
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
        st.caps,
        false,
    );

    let kpi_row = format!("{} {} {} {}", p_dec, p_pre, p_lat, p_req);
    if visible_len(&kpi_row) <= inner_w {
        body.push(kpi_row);
    } else {
        body.push(format!("{} {}", p_dec, p_pre));
        body.push(format!("{} {}", p_lat, p_req));
    }

    // Row 2: Live decode throughput waveform
    let dec_hist: Vec<f32> = st.flare_decode_hist.iter().map(|&v| v as f32).collect();
    let peak_obs = dec_hist
        .iter()
        .copied()
        .fold(fl.tps_1m as f32, f32::max);
    let scale = peak_obs.max(100.0);
    let wf_rows = if max_rows >= 11 { 2 } else { 1 };
    let wf_w = inner_w.saturating_sub(20).max(14);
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
        body.push(format!("{}{}", lbl, wl));
    }

    // Row 3: Stacked KV Cache + Prefix Cache Hit Rate
    if fl.kv_total > 0.0 {
        let a_f = (fl.kv_active / fl.kv_total) as f32;
        let c_f = (fl.kv_cached / fl.kv_total) as f32;
        let kv_bar_w = inner_w.saturating_sub(58).clamp(12, 32);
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
        body.push(format!(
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

    // Optional Host Cache (DRAM / NVMe offload)
    if fl.host_cache_mem_bytes > 0.0
        || fl.host_cache_disk_bytes > 0.0
        || fl.host_cache_in_bps > 0.0
        || fl.host_cache_out_bps > 0.0
    {
        let in_mb = fl.host_cache_in_bps / (1024.0 * 1024.0);
        let out_mb = fl.host_cache_out_bps / (1024.0 * 1024.0);
        body.push(format!(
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

    // Row 4 & 5: Speculative Decoding / MTP Telemetry
    if fl.draft_rounds > 0 || !fl.mtp_depths.is_empty() {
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
        body.push(format!(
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

        if !fl.mtp_depths.is_empty() {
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
            body.push(format!("{}DEPTH{} {}", fg(t.muted), RESET, cells.join("  ")));
        }
    }

    let bcol = if is_busy {
        let breathe = 0.35 + 0.28 * ((st.now_s * 3.2) as f32).sin().abs();
        lerp_rgb(t.border, t.aqua, breathe)
    } else {
        t.border
    };
    draw_card(&title, &rtag, &body, width, bcol)
}

fn render_footer(st: &RenderState<'_>, cols: usize) -> String {
    let t = st.theme;
    let mut items = vec![
        ("q", "quit".to_string()),
        ("Space", "pause".to_string()),
        ("t", format!("theme:{}", t.name)),
        ("+/-", format!("{:.2}s", st.interval_s)),
        ("r", "reset".to_string()),
    ];
    if st.flare.is_some_and(|f| f.endpoint_count > 1) {
        items.insert(3, ("Tab", "flare".to_string()));
    }
    if cols >= 96 {
        items.insert(3, ("c", format!("caps:{}", st.caps.name())));
    }
    let sep = format!("  {}·{}  ", fg(t.sep), RESET);
    let mut out = String::from(" ");
    for (idx, (k, v)) in items.iter().enumerate() {
        let seg = format!(
            "{}{}[{}]{} {}{}{}",
            fg(t.aqua),
            BOLD,
            k,
            RESET,
            fg(t.muted),
            v,
            RESET
        );
        let cand = if idx == 0 {
            format!("{}{}", out, seg)
        } else {
            format!("{}{}{}", out, sep, seg)
        };
        if visible_len(&cand) <= cols.saturating_sub(1) {
            out = cand;
        }
    }
    out
}

pub fn render_frame(st: &RenderState<'_>, cols: usize, rows: usize) -> String {
    let cols = cols.max(60);
    let rows = rows.max(16);

    let mut lines: Vec<String> = Vec::with_capacity(rows + 2);
    lines.push(render_header(st, cols));
    lines.push(String::new());

    let compact_gpu = rows < 28;
    if st.gpus.len() >= 2 && cols >= 112 {
        let gap = 2;
        let left_w = (cols - gap) / 2;
        let right_w = cols - gap - left_w;
        let mut i = 0;
        while i < st.gpus.len() {
            if i + 1 < st.gpus.len() {
                let c1 = render_gpu_card(st, &st.gpus[i], left_w, compact_gpu);
                let c2 = render_gpu_card(st, &st.gpus[i + 1], right_w, compact_gpu);
                lines.extend(hstack_cards(&c1, &c2, left_w, right_w, gap));
                i += 2;
            } else {
                lines.extend(render_gpu_card(st, &st.gpus[i], cols, compact_gpu));
                i += 1;
            }
        }
    } else if !st.gpus.is_empty() {
        for g in st.gpus {
            lines.extend(render_gpu_card(st, g, cols, true));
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

    let remaining = rows.saturating_sub(lines.len() + 2).max(6);
    lines.extend(render_flare_panel(st, cols, remaining));

    while lines.len() < rows.saturating_sub(1) {
        lines.push(String::new());
    }
    lines.truncate(rows.saturating_sub(1));
    lines.push(render_footer(st, cols));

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn visible_len_ignores_ansi_sequences() {
        let s = format!("{}✦{} {}OK{}", fg((248, 184, 62)), RESET, BOLD, RESET);
        assert_eq!(visible_len(&s), 4);
    }

    #[test]
    fn pad_ansi_exact_width_truncates_and_pads() {
        let s = format!("{}abcdef{}", fg((100, 200, 250)), RESET);
        assert_eq!(visible_len(&pad_ansi(&s, 10)), 10);
        assert_eq!(visible_len(&pad_ansi(&s, 3)), 3);
    }
}
