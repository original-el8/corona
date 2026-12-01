---
name: corona-dev
description: >-
  Extend, customize, add or remove metrics, edit panels or themes, test, and
  release the corona Rust GPU and Flare inference telemetry dashboard. Use when
  asked to add or remove GPU or Flare metrics in corona, customize panels or
  layouts, add themes, regenerate corona screenshots, or publish a corona release.
---

# Developing and Customizing `corona`

`corona` is a standalone Rust TUI dashboard (`libc`-only dependency, runtime `dlopen("libnvidia-ml.so.1")`, built-in HTTP/1.1 Prometheus scraper) for NVIDIA GPUs and Flare inference servers.

## Module Map

| File | Responsibility |
| --- | --- |
| `src/main.rs` | CLI parsing (`--url`, `--theme`, `--caps`, `--hide`, `--show`, `--metric`, `--list-metrics`, `--demo-frame`), event loop, `--demo-frame` fixture |
| `src/metrics.rs` | Declarative `GpuMetric` & `FlareSection` registries, `CustomMetricSpec`, `MetricsConfig` (`--hide`/`--show`/`--metric`/`CORONA_HIDE`/`CORONA_METRICS`) |
| `src/ui.rs` | Shared TrueColor primitives (`fg`, `bg`, `visible_len`, `pad_ansi`, `render_pill`, `render_gauge`, `render_stacked_kv_bar`, `render_waveform`, `draw_card`, `hstack_cards`, number formatters) |
| `src/panels/mod.rs` | `RenderState` and top-level `render_frame()` orchestrating header, GPU grid, Flare panel, and footer |
| `src/panels/header.rs` | Top pill bar (`CORONA`, host, CPU/RAM/power, Flare badge, state) and bottom keybinding footer |
| `src/panels/gpu.rs` | Modular GPU card iterating over `MetricsConfig.gpu_metrics` (`row_sm`, `row_bw`, `row_vram`, `row_power`, `push_hist_rows`, `row_procs`) |
| `src/panels/flare.rs` | Modular Flare panel iterating over `MetricsConfig.flare_sections` (`push_kpi_rows`, `push_wave_rows`, `push_kv_row`, `push_host_cache_row`, `push_mtp_row`, `push_depth_row`, `push_custom_metrics_row`) |
| `src/nvml.rs` | Runtime `dlopen` NVML FFI bindings (`GpuSample`, `short_gpu_name`) |
| `src/flare.rs` | Local Flare discovery (`/proc`, `ss`, ports), HTTP `/v1/models` & `/metrics` scraper, `FlareSnapshot` (including `raw_metrics: BTreeMap<String, f64>`) |
| `src/sys.rs` | Linux `/proc/stat`, `/proc/meminfo`, and `/sys/class/hwmon` host telemetry |
| `src/theme.rs` | 9 monochrome-surface themes, `CapStyle`, shared preference sync with `agy-cockpit` |

## Runtime Metric Controls (No Recompile)

Inspect built-in metric IDs:

```bash
corona --list-metrics
```

- **Hide metrics or entire panels**: `corona --hide gpu.bw,flare.host_cache` or `CORONA_HIDE=gpu.procs,flare.depth` (panels: `gpu`, `flare`).
- **Show / reorder specific metrics**: `corona --show gpu.sm,gpu.vram,gpu.pwr,flare.kpi,flare.kv`.
- **Add any Flare Prometheus scalar live**:
  ```bash
  corona --metric "BATCH=flare_active_requests:req" --metric "SLOTS=flare_free_request_slots"
  ```
  All unlabelled Prometheus scalars scraped from `/metrics` are automatically exposed in `FlareSnapshot.raw_metrics` and rendered in the `flare.custom` section.

## Adding a Built-In Metric

### A. Adding a GPU Metric

1. **Collect in `src/nvml.rs`**:
   - Add the `Option<T>` field to `GpuSample`.
   - Load the NVML symbol with `load_sym::<FnType>(lib, "nvmlDeviceGet...")` inside `NvmlReader::new()` (keep optional symbols as `Option<FnType>` so older drivers degrade cleanly).
   - Populate the field in `NvmlReader::sample()`.
2. **Register in `src/metrics.rs`**:
   - Add a variant to `GpuMetric`, append it to `GpuMetric::ALL`, and map its `id()`, `desc()`, and `parse()` aliases.
3. **Render in `src/panels/gpu.rs`**:
   - Add a match arm in `render_gpu_metric()` calling a dedicated helper (e.g., `row_ecc(ctx)`).
   - Use primitives from `crate::ui` (`render_gauge`, `fg`, `visible_len`) and respect `ctx.inner_w` so narrow terminals never clip.
4. **Update demo fixture in `src/main.rs`**:
   - Populate the new field in `render_demo_frame()` so `--demo-frame` and README screenshots stay accurate.

### B. Adding a Flare Inference Metric or Section

1. **Extract in `src/flare.rs`**:
   - Add a typed field to `FlareSnapshot`.
   - In `FlareTracker::poll()`, read scalar values from `sc.get("flare_...")` or labeled series from `lb.get("flare_...")` (compute rates using `dt` against `self.prev_scalars` / `self.prev_labeled` when tracking monotonic `_total` counters).
   - Add or extend a unit test in `src/flare.rs` with representative Prometheus text lines.
2. **Register in `src/metrics.rs`**:
   - To add a new toggleable row/section, add a variant to `FlareSection`, append to `FlareSection::ALL`, and update `id()`, `desc()`, `parse()`.
   - If the metric fits inside an existing section (e.g., a pill in `flare.kpi`), wire it directly in `src/panels/flare.rs`.
3. **Render in `src/panels/flare.rs`**:
   - Add the helper (e.g., `push_batch_row(ctx, out)`) and match arm in `render_flare_section()`.
   - Return early when the metric is absent or zero if it is optional so servers without that feature stay uncluttered.
4. **Update demo fixture in `src/main.rs`**:
   - Populate the field in `render_demo_frame()`.

## Removing a Built-In Metric

- **Soft removal (keep available via `--show`)**: Remove the variant from `MetricsConfig::default()`'s default `gpu_metrics` / `flare_sections` list while keeping the enum variant and renderer.
- **Hard removal**: Delete the variant from `src/metrics.rs`, remove its helper and match arm in `src/panels/{gpu,flare}.rs`, remove unused fields from `GpuSample` / `FlareSnapshot`, and clean up `render_demo_frame()`.

## Adding or Editing a Theme

1. Follow the strict 3-elevation monochrome surface rule: `track_bg < pill_bg < hero_bg`, keeping semantic hues on foregrounds, bars, and waveforms only.
2. Add the `Theme` entry to `THEMES` in `src/theme.rs` (keep names and RGB palettes synchronized with `agy-cockpit/src/theme.rs`).
3. Add a matching canvas entry in `scripts/render_previews.py` (`THEME_CANVAS`) and update `README.md`.

## Validation, Local Install & Release

```bash
# Run unit tests and build stripped release binary (verify zero warnings)
cargo test
cargo build --release

# Verify single-frame render and metric toggles
./target/release/corona --list-metrics
./target/release/corona --demo-frame --theme cyberpunk --cols 128 --rows 23

# Install locally
install -m 755 target/release/corona ~/.local/bin/corona

# Regenerate README screenshots (requires Pillow) and inspect visually
python3 scripts/render_previews.py
```

To publish a new prebuilt release (`linux-x86_64` and `linux-aarch64` via `.github/workflows/release.yml`), bump `version` in `Cargo.toml`, commit, tag, and push:

```bash
git tag -a vX.Y.Z -m "corona vX.Y.Z"
git push origin main vX.Y.Z
```
