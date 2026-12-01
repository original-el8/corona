//! Top cockpit header bar and bottom interactive keybinding footer.

use std::fmt::Write as _;

use crate::panels::RenderState;
use crate::theme::{lerp_rgb, sample_gradient, temp_color};
use crate::ui::{
    BOLD, RESET, STAR_FRAMES, animated_gradient_text, fg, fmt_gib_pair, fmt_uptime, fmt_watts,
    gradient_text, render_arrow_stream, render_pill, visible_len,
};

pub fn render_header(st: &RenderState<'_>, cols: usize) -> String {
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
        render_pill(
            &format!("{}◇ NO FLARE{}", fg(t.muted), RESET),
            t.pill_bg,
            st.caps,
            false,
        )
    };

    let state_pill = if st.paused {
        render_pill(
            &format!("{}{}❚❚ PAUSED{}", fg(t.amber), BOLD, RESET),
            t.hero_bg,
            st.caps,
            false,
        )
    } else {
        render_pill(
            &format!("{}{}{}", fg(t.muted), t.name, RESET),
            t.pill_bg,
            st.caps,
            false,
        )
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

pub fn render_footer(st: &RenderState<'_>, cols: usize) -> String {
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
