# corona

`corona` is a standalone Rust terminal telemetry dashboard for NVIDIA GPUs and Flare inference servers.

![corona dashboard preview](assets/hero.png)

It compiles to a single stripped binary with one Cargo dependency (`libc`), loads `libnvidia-ml.so.1` dynamically at runtime via `dlopen`, and automatically discovers locally running Flare instances to display live GPU silicon metrics alongside inference throughput, KV cache occupancy, and speculative decoding acceptance.

## Features

- **Direct NVML GPU cards** (no `nvidia-smi` subprocesses, no compile-time CUDA SDK requirement):
  - SM compute utilization with live/max SM clock (`MHz`)
  - Memory controller bandwidth utilization with live/max memory clock (`MHz`)
  - VRAM allocation bar and GiB readout (`nvmlDeviceGetMemoryInfo_v2`, degrading cleanly on unified-memory GPUs)
  - Power draw vs. enforced power limit, GPU temperature, fan speed, PCIe throughput, P-state, and active clock throttle reasons
  - Scrolling multi-row TrueColor compute waveform and top compute processes per GPU
- **Host summary**: CPU utilization (`/proc/stat` delta), RAM usage (`/proc/meminfo`), and total system silicon power draw (`/sys/class/hwmon` socket power meters + GPU power).
- **Automatic Flare inference discovery & telemetry**:
  - Discovers local `flare run` / `flare serve` processes via `/proc/<pid>/cmdline`, listening TCP sockets (`ss`), and standard port probes, or connects to an explicit `--url`.
  - Polls `/v1/models` and Prometheus `/metrics` over a built-in HTTP/1.1 client.
  - Displays live decode `tok/s` (total, per-request, and 1-minute rolling average), live prefill `tok/s`, live GPU scheduler step latency (`ms`), median TTFT, active/max concurrency, and a scrolling `tok/s` waveform.
  - Displays a stacked active + prefix-cached KV bar, prefix-cache hit rate, reused token count, checkpoints, and optional DRAM/NVMe host-cache bandwidth.
  - Displays speculative decoding (MTP) mean tokens/step, overall acceptance rate, CUDA graph launch counts, and per-depth (`d1..dN`) acceptance meters.
- **24-bit TrueColor pill-deck UI**:
  - 9 monochrome-surface themes (`amber`, `midnight`, `obsidian`, `cyberpunk`, `tokyo`, `synthwave`, `jade`, `nord`, `catppuccin`) with Powerline rounded (` … `) or pure-Unicode half-block (`▐ … ▌`) endcaps.
  - Smooth 10 FPS animated headers, chasing activity arrows, and specular gauge shimmer while keeping hardware and HTTP sampling at a configurable interval (default `0.5s`).

## Install

### Quick Install (Prebuilt Binary)

Downloads the prebuilt Linux release binary (`linux-x86_64` or `linux-aarch64`) with SHA-256 verification to `~/.local/bin/corona`:

```bash
curl -fsSL https://raw.githubusercontent.com/original-el8/corona/main/install.sh | sh
```

### Build from Source

Requires a Rust toolchain (`rustc` + `cargo`) on Linux (`aarch64` or `x86_64`):

```bash
git clone https://github.com/original-el8/corona.git
cd corona
./install.sh --from-source
```

Because `libnvidia-ml.so.1` is loaded dynamically at runtime, the resulting binary can be copied directly between compatible Linux hosts (both GPU nodes and CPU-only hosts).

## Usage

```bash
# Auto-discover GPUs and any local Flare instance
corona

# Target a specific Flare server (local or remote)
corona --url http://127.0.0.1:18090

# Choose theme, pill cap style, or sampling interval
corona --theme amber --caps round --interval 0.5

# Render a single frame to stdout and exit
corona --once

# List available themes or built-in metric IDs
corona --themes
corona --list-metrics

# Hide or reorder specific GPU metrics / Flare sections
corona --hide gpu.bw,flare.host_cache
corona --show gpu.sm,gpu.vram,gpu.pwr,flare.kpi,flare.kv

# Display arbitrary Flare Prometheus scalars without recompiling
corona --metric "SLOTS=flare_free_request_slots" --metric "QUEUE=flare_pending_requests:req"
```

### Interactive Keys

| Key | Action |
| --- | --- |
| `q` / `Esc` | Quit |
| `Space` / `p` | Pause / resume telemetry sampling |
| `t` | Cycle color theme (persists to `~/.config/corona/prefs.json`) |
| `c` | Toggle pill endcap style (`round` / `block`) |
| `Tab` | Switch between multiple discovered Flare servers |
| `+` / `-` | Adjust sampling interval (`0.25s` to `2.0s`) |
| `r` | Reset waveform history and re-scan Flare endpoints |

### tmux Popup Binding

Add a floating popup binding to `~/.tmux.conf`:

```tmux
bind g display-popup -E -w 92% -h 86% -T " ✦ CORONA — GPU & FLARE TELEMETRY " "corona"
```

## Themes

All 9 monochrome-surface themes (`amber`, `midnight`, `obsidian`, `cyberpunk`, `tokyo`, `synthwave`, `jade`, `nord`, `catppuccin`) synchronize with [agy-cockpit](https://github.com/original-el8/agy-cockpit) and `tmux` when present:

![corona theme showcase](assets/themes.png)

## Configuration & Environment

- `CORONA_THEME`: default theme name (`amber`, `midnight`, `obsidian`, `cyberpunk`, `tokyo`, `synthwave`, `jade`, `nord`, `catppuccin`)
- `CORONA_CAPS`: pill endcap style (`round` or `block`)
- `~/.config/corona/prefs.json`: saved theme and cap preferences written by interactive `t` / `c` toggles

To regenerate the PNG screenshots in `assets/` (requires Pillow):

```bash
cargo build --release && python3 scripts/render_previews.py
```

## License

Apache License 2.0 — see [LICENSE](LICENSE).
