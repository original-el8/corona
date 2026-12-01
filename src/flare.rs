//! Local Flare inference server auto-discovery, HTTP/1.1 client, and Prometheus metrics tracker.

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::fs;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

#[derive(Clone, Debug)]
pub struct FlareEndpoint {
    pub url: String,
    pub host: String,
    pub port: u16,
}

#[derive(Clone, Debug, Default)]
pub struct ModelInfo {
    pub id: String,
    pub max_model_len: Option<u64>,
    pub max_concurrency: Option<u64>,
    pub prefill_chunk_size: Option<u64>,
}

#[derive(Clone, Debug)]
pub struct MtpDepthStat {
    pub depth: u32,
    pub rate: f32,
    pub live: bool,
}

#[derive(Clone, Debug)]
pub struct FlareSnapshot {
    pub url: String,
    pub endpoint_count: usize,
    pub endpoint_idx: usize,
    pub model: ModelInfo,
    pub uptime_s: Option<f64>,
    pub active_reqs: u64,
    pub max_conc: u64,
    pub pending_reqs: u64,
    pub completed_reqs: u64,
    pub cancelled_reqs: u64,
    pub live_decode_tps: Option<f64>,
    pub tps_1m: f64,
    pub live_prefill_tps: Option<f64>,
    pub prefill_total: f64,
    pub generated_total: f64,
    pub step_ms: Option<f64>,
    pub ttft_ms: Option<f64>,
    pub kv_total: f64,
    pub kv_active: f64,
    pub kv_cached: f64,
    pub cache_hit_rate: Option<f64>,
    pub cache_reused_toks: f64,
    pub checkpoints: u64,
    pub host_cache_mem_bytes: f64,
    pub host_cache_disk_bytes: f64,
    pub host_cache_in_bps: f64,
    pub host_cache_out_bps: f64,
    pub mtp_depths: Vec<MtpDepthStat>,
    pub mtp_accept_rate: Option<f64>,
    pub mean_toks_per_step: Option<f64>,
    pub draft_rounds: u64,
    pub graphs: Vec<(String, f64)>,
    pub raw_metrics: BTreeMap<String, f64>,
}

type LabeledSeries = HashMap<String, Vec<(HashMap<String, String>, f64)>>;

pub fn parse_http_url(raw: &str) -> Option<(String, u16)> {
    let trimmed = raw.trim().trim_end_matches('/');
    let stripped = trimmed
        .strip_prefix("http://")
        .or_else(|| trimmed.strip_prefix("https://"))
        .unwrap_or(trimmed);
    let authority = stripped.split('/').next().unwrap_or(stripped);
    if let Some(rest) = authority.strip_prefix('[') {
        let (host, port_part) = rest.split_once(']')?;
        let port = port_part.strip_prefix(':')?.parse::<u16>().ok()?;
        let norm = if host == "::" { "127.0.0.1" } else { host };
        return Some((norm.to_string(), port));
    }
    if let Some((host, port_s)) = authority.rsplit_once(':') {
        let port = port_s.parse::<u16>().ok()?;
        let norm = if host == "0.0.0.0" || host == "*" {
            "127.0.0.1"
        } else {
            host
        };
        return Some((norm.to_string(), port));
    }
    Some((authority.to_string(), 80))
}

fn http_get(host: &str, port: u16, path: &str, timeout: Duration) -> Option<String> {
    let addr: SocketAddr = (host, port).to_socket_addrs().ok()?.next()?;
    let mut stream = TcpStream::connect_timeout(&addr, timeout).ok()?;
    let _ = stream.set_read_timeout(Some(timeout));
    let _ = stream.set_write_timeout(Some(timeout));

    let req = format!(
        "GET {} HTTP/1.1\r\nHost: {}:{}\r\nAccept: */*\r\nConnection: close\r\n\r\n",
        path, host, port
    );
    stream.write_all(req.as_bytes()).ok()?;

    let mut raw = Vec::with_capacity(16 * 1024);
    stream.read_to_end(&mut raw).ok()?;
    let split = raw.windows(4).position(|w| w == b"\r\n\r\n")?;
    let header_str = std::str::from_utf8(&raw[..split]).ok()?;
    let status_line = header_str.lines().next()?;
    let code = status_line.split_whitespace().nth(1)?;
    if code != "200" {
        return None;
    }

    let body_bytes = &raw[split + 4..];
    let is_chunked = header_str.lines().any(|l| {
        let lower = l.to_ascii_lowercase();
        lower.starts_with("transfer-encoding:") && lower.contains("chunked")
    });

    if is_chunked {
        decode_chunked(body_bytes).and_then(|v| String::from_utf8(v).ok())
    } else {
        Some(String::from_utf8_lossy(body_bytes).into_owned())
    }
}

fn decode_chunked(mut data: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    loop {
        let crlf = data.windows(2).position(|w| w == b"\r\n")?;
        let size_str = std::str::from_utf8(&data[..crlf])
            .ok()?
            .split(';')
            .next()?
            .trim();
        let size = usize::from_str_radix(size_str, 16).ok()?;
        data = &data[crlf + 2..];
        if size == 0 {
            break;
        }
        if data.len() < size {
            return None;
        }
        out.extend_from_slice(&data[..size]);
        data = &data[size..];
        if data.starts_with(b"\r\n") {
            data = &data[2..];
        }
    }
    Some(out)
}

pub fn discover_flare_endpoints(explicit_url: Option<&str>) -> Vec<FlareEndpoint> {
    if let Some(raw) = explicit_url {
        if let Some((host, port)) = parse_http_url(raw) {
            return vec![FlareEndpoint {
                url: format!("http://{}:{}", host, port),
                host,
                port,
            }];
        }
        return Vec::new();
    }

    let mut found: HashMap<String, FlareEndpoint> = HashMap::new();

    // 1. Scan /proc/<pid>/cmdline for running `flare run|serve` binaries.
    if let Ok(entries) = fs::read_dir("/proc") {
        for entry in entries.flatten() {
            let fname = entry.file_name();
            if fname.to_str().and_then(|s| s.parse::<u32>().ok()).is_none() {
                continue;
            }
            let Ok(raw) = fs::read(entry.path().join("cmdline")) else {
                continue;
            };
            if raw.is_empty() {
                continue;
            }
            let parts: Vec<String> = raw
                .split(|&b| b == 0)
                .filter(|s| !s.is_empty())
                .map(|s| String::from_utf8_lossy(s).into_owned())
                .collect();
            if parts.len() < 2 {
                continue;
            }
            let exe = Path::new(&parts[0])
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            if exe != "flare" && !(exe.starts_with("flare-") && exe.contains("cli")) {
                continue;
            }
            if !matches!(parts[1].as_str(), "run" | "serve" | "server") {
                continue;
            }

            let mut host = "127.0.0.1".to_string();
            let mut port = 8080u16;
            for (idx, tok) in parts.iter().enumerate() {
                if (tok == "--host" || tok == "-H") && idx + 1 < parts.len() {
                    let h = &parts[idx + 1];
                    host = if matches!(h.as_str(), "0.0.0.0" | "::" | "[::]") {
                        "127.0.0.1".to_string()
                    } else {
                        h.clone()
                    };
                } else if let Some(h) = tok.strip_prefix("--host=") {
                    host = if matches!(h, "0.0.0.0" | "::" | "[::]") {
                        "127.0.0.1".to_string()
                    } else {
                        h.to_string()
                    };
                } else if (tok == "--port" || tok == "-p") && idx + 1 < parts.len() {
                    if let Ok(p) = parts[idx + 1].parse::<u16>() {
                        port = p;
                    }
                } else if let Some(p_s) = tok.strip_prefix("--port=")
                    && let Ok(p) = p_s.parse::<u16>()
                {
                    port = p;
                }
            }
            let url = format!("http://{}:{}", host, port);
            found.insert(
                url.clone(),
                FlareEndpoint { url, host, port },
            );
        }
    }

    // 2. Inspect listening sockets owned by `flare` via `ss -tlnp`.
    if let Ok(output) = Command::new("ss").args(["-tlnp"]).output()
        && output.status.success()
    {
        let stdout = String::from_utf8_lossy(&output.stdout);
        for line in stdout.lines() {
            if !line.contains("\"flare\"") {
                continue;
            }
            let cols: Vec<&str> = line.split_whitespace().collect();
            if cols.len() < 4 {
                continue;
            }
            if let Some((host, port)) = parse_http_url(cols[3]) {
                let url = format!("http://{}:{}", host, port);
                found
                    .entry(url.clone())
                    .or_insert(FlareEndpoint { url, host, port });
            }
        }
    }

    // 3. Fallback quick probe on standard local ports when process scan finds none.
    if found.is_empty() {
        for port in [18090u16, 18080, 8080, 8000] {
            if let Some(body) = http_get("127.0.0.1", port, "/metrics", Duration::from_millis(120))
                && body.contains("flare_")
            {
                let url = format!("http://127.0.0.1:{}", port);
                found.insert(
                    url.clone(),
                    FlareEndpoint {
                        url,
                        host: "127.0.0.1".to_string(),
                        port,
                    },
                );
            }
        }
    }

    let mut list: Vec<FlareEndpoint> = found.into_values().collect();
    list.sort_by(|a, b| a.url.cmp(&b.url));
    list
}

/// Extract model metadata fields from Flare's `/v1/models` JSON response without a JSON crate.
pub fn parse_models_json(body: &str) -> ModelInfo {
    let extract_str = |key: &str| -> Option<String> {
        let needle = format!("\"{}\":", key);
        let pos = body.find(&needle)?;
        let rest = body[pos + needle.len()..].trim_start();
        let rest = rest.strip_prefix('"')?;
        let end = rest.find('"')?;
        Some(rest[..end].to_string())
    };
    let extract_u64 = |key: &str| -> Option<u64> {
        let needle = format!("\"{}\":", key);
        let pos = body.find(&needle)?;
        let rest = body[pos + needle.len()..].trim_start();
        let len = rest.bytes().take_while(|b| b.is_ascii_digit()).count();
        if len == 0 {
            return None;
        }
        rest[..len].parse::<u64>().ok()
    };

    // Anchor inside `"data":[` so `"object":"list"` is skipped and model `"id"` is matched first.
    let scope = body.find("\"data\"").map(|i| &body[i..]).unwrap_or(body);
    let id = {
        let needle = "\"id\":";
        scope
            .find(needle)
            .and_then(|pos| {
                let rest = scope[pos + needle.len()..].trim_start().strip_prefix('"')?;
                let end = rest.find('"')?;
                Some(rest[..end].to_string())
            })
            .or_else(|| extract_str("id"))
            .unwrap_or_else(|| "Flare Server".to_string())
    };

    ModelInfo {
        id,
        max_model_len: extract_u64("max_model_len"),
        max_concurrency: extract_u64("max_concurrency"),
        prefill_chunk_size: extract_u64("prefill_chunk_size"),
    }
}

/// Parse Prometheus 0.0.4 exposition text into scalar gauges and labeled series.
pub fn parse_prometheus(text: &str) -> (HashMap<String, f64>, LabeledSeries) {
    let mut scalars = HashMap::new();
    let mut labeled: LabeledSeries = HashMap::new();

    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }

        let (name, labels, val_str) = if let Some(brace_start) = line.find('{') {
            let Some(brace_end) = line[brace_start + 1..].find('}') else {
                continue;
            };
            let brace_end = brace_start + 1 + brace_end;
            let name = &line[..brace_start];
            if name.ends_with("_bucket") {
                continue;
            }
            let lbl_raw = &line[brace_start + 1..brace_end];
            let val_part = line[brace_end + 1..].split_whitespace().next().unwrap_or("");
            (name, Some(parse_prom_labels(lbl_raw)), val_part)
        } else {
            let mut it = line.split_whitespace();
            let Some(name) = it.next() else { continue };
            if name.ends_with("_bucket") {
                continue;
            }
            let Some(val_part) = it.next() else { continue };
            (name, None, val_part)
        };

        let Ok(val) = val_str.parse::<f64>() else {
            continue;
        };
        if !val.is_finite() {
            continue;
        }

        if let Some(lbls) = labels {
            labeled.entry(name.to_string()).or_default().push((lbls, val));
        } else {
            scalars.insert(name.to_string(), val);
        }
    }

    (scalars, labeled)
}

fn parse_prom_labels(raw: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    let bytes = raw.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        while i < bytes.len() && (bytes[i] == b',' || bytes[i].is_ascii_whitespace()) {
            i += 1;
        }
        let k_start = i;
        while i < bytes.len() && bytes[i] != b'=' {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        let key = raw[k_start..i].trim();
        i += 1; // skip '='
        if i >= bytes.len() || bytes[i] != b'"' {
            break;
        }
        i += 1; // skip '"'
        let v_start = i;
        while i < bytes.len() && bytes[i] != b'"' {
            if bytes[i] == b'\\' && i + 1 < bytes.len() {
                i += 2;
            } else {
                i += 1;
            }
        }
        let val = &raw[v_start..i.min(bytes.len())];
        if i < bytes.len() {
            i += 1;
        }
        if !key.is_empty() {
            map.insert(key.to_string(), val.to_string());
        }
    }
    map
}

pub struct FlareTracker {
    explicit_url: Option<String>,
    endpoints: Vec<FlareEndpoint>,
    selected_idx: usize,
    last_discover: Option<Instant>,
    last_models: Option<Instant>,
    model_info: ModelInfo,
    prev_ts: Option<Instant>,
    prev_scalars: HashMap<String, f64>,
    prev_labeled: LabeledSeries,
    pub decode_hist: VecDeque<f64>,
    pub prefill_hist: VecDeque<f64>,
    has_snapshot: bool,
}

impl FlareTracker {
    pub fn new(explicit_url: Option<String>) -> Self {
        Self {
            explicit_url,
            endpoints: Vec::new(),
            selected_idx: 0,
            last_discover: None,
            last_models: None,
            model_info: ModelInfo::default(),
            prev_ts: None,
            prev_scalars: HashMap::new(),
            prev_labeled: HashMap::new(),
            decode_hist: VecDeque::with_capacity(80),
            prefill_hist: VecDeque::with_capacity(80),
            has_snapshot: false,
        }
    }

    pub fn reset_history(&mut self) {
        self.decode_hist.clear();
        self.prefill_hist.clear();
        self.prev_ts = None;
        self.prev_scalars.clear();
        self.prev_labeled.clear();
        self.last_discover = None;
        self.last_models = None;
    }

    pub fn cycle_endpoint(&mut self) {
        if self.endpoints.len() > 1 {
            self.selected_idx = (self.selected_idx + 1) % self.endpoints.len();
            self.reset_history();
        }
    }

    fn sum_labeled(labeled: &LabeledSeries, metric: &str, filter: &[(&str, &str)]) -> f64 {
        let Some(series) = labeled.get(metric) else {
            return 0.0;
        };
        let mut total = 0.0;
        for (lbls, val) in series {
            if filter
                .iter()
                .all(|&(k, v)| lbls.get(k).map(String::as_str) == Some(v))
            {
                total += *val;
            }
        }
        total
    }

    pub fn poll(&mut self) -> Option<FlareSnapshot> {
        let now = Instant::now();
        let discover_ttl = if self.has_snapshot {
            Duration::from_secs(12)
        } else {
            Duration::from_secs(3)
        };

        if self
            .last_discover
            .is_none_or(|t| now.duration_since(t) >= discover_ttl)
        {
            let prev_url = self
                .endpoints
                .get(self.selected_idx)
                .map(|e| e.url.clone());
            self.endpoints = discover_flare_endpoints(self.explicit_url.as_deref());
            self.last_discover = Some(now);
            if let Some(pu) = prev_url
                && let Some(pos) = self.endpoints.iter().position(|e| e.url == pu)
            {
                self.selected_idx = pos;
            }
            if self.endpoints.is_empty() {
                self.has_snapshot = false;
                self.model_info = ModelInfo::default();
                return None;
            }
        }

        if self.endpoints.is_empty() {
            return None;
        }
        self.selected_idx %= self.endpoints.len();
        let ep = self.endpoints[self.selected_idx].clone();

        if self
            .last_models
            .is_none_or(|t| now.duration_since(t) >= Duration::from_secs(15))
            || self.model_info.id.is_empty()
        {
            if let Some(body) = http_get(&ep.host, ep.port, "/v1/models", Duration::from_millis(500))
            {
                self.model_info = parse_models_json(&body);
            }
            self.last_models = Some(now);
        }

        let raw_metrics = http_get(&ep.host, ep.port, "/metrics", Duration::from_millis(500))?;
        if !raw_metrics.contains("flare_") {
            self.has_snapshot = false;
            self.last_discover = None;
            return None;
        }

        let (sc, lb) = parse_prometheus(&raw_metrics);
        let dt = self
            .prev_ts
            .map(|t| now.duration_since(t).as_secs_f64())
            .unwrap_or(0.0);

        let mut live_decode_tps = None;
        let mut live_prefill_tps = None;
        let mut live_step_ms = None;

        if dt >= 0.15 && !self.prev_scalars.is_empty() {
            let d_gen = sc.get("flare_generated_tokens_total").copied().unwrap_or(0.0)
                - self
                    .prev_scalars
                    .get("flare_generated_tokens_total")
                    .copied()
                    .unwrap_or(0.0);
            if d_gen >= 0.0 {
                let rate = d_gen / dt;
                live_decode_tps = Some(rate);
                if self.decode_hist.len() >= 80 {
                    self.decode_hist.pop_front();
                }
                self.decode_hist.push_back(rate);
            }

            let d_pre = sc.get("flare_prefill_tokens_total").copied().unwrap_or(0.0)
                - self
                    .prev_scalars
                    .get("flare_prefill_tokens_total")
                    .copied()
                    .unwrap_or(0.0);
            if d_pre >= 0.0 {
                let rate = d_pre / dt;
                live_prefill_tps = Some(rate);
                if self.prefill_hist.len() >= 80 {
                    self.prefill_hist.pop_front();
                }
                self.prefill_hist.push_back(rate);
            }

            let d_ns = Self::sum_labeled(&lb, "flare_scheduler_execution_nanoseconds_total", &[])
                - Self::sum_labeled(
                    &self.prev_labeled,
                    "flare_scheduler_execution_nanoseconds_total",
                    &[],
                );
            let d_ex = Self::sum_labeled(&lb, "flare_scheduler_executions_total", &[])
                - Self::sum_labeled(&self.prev_labeled, "flare_scheduler_executions_total", &[]);
            if d_ex > 0.0 && d_ns >= 0.0 {
                live_step_ms = Some((d_ns / d_ex) / 1e6);
            }
        }

        let step_ms = live_step_ms.or_else(|| {
            let tot_ns =
                Self::sum_labeled(&lb, "flare_scheduler_execution_nanoseconds_total", &[]);
            let tot_ex = Self::sum_labeled(&lb, "flare_scheduler_executions_total", &[]);
            (tot_ex > 0.0).then_some((tot_ns / tot_ex) / 1e6)
        });

        let mut depth_nums = BTreeSet::new();
        if let Some(series) = lb.get("flare_speculative_drafts_total") {
            for (lbls, _) in series {
                if let Some(d) = lbls.get("depth").and_then(|s| s.parse::<u32>().ok()) {
                    depth_nums.insert(d);
                }
            }
        }

        let mut mtp_depths = Vec::new();
        for d in depth_nums {
            let ds = d.to_string();
            let off_cur = Self::sum_labeled(
                &lb,
                "flare_speculative_drafts_total",
                &[("depth", &ds), ("outcome", "offered")],
            );
            let acc_cur = Self::sum_labeled(
                &lb,
                "flare_speculative_drafts_total",
                &[("depth", &ds), ("outcome", "accepted")],
            );
            let off_prev = Self::sum_labeled(
                &self.prev_labeled,
                "flare_speculative_drafts_total",
                &[("depth", &ds), ("outcome", "offered")],
            );
            let acc_prev = Self::sum_labeled(
                &self.prev_labeled,
                "flare_speculative_drafts_total",
                &[("depth", &ds), ("outcome", "accepted")],
            );
            let d_off = off_cur - off_prev;
            let d_acc = acc_cur - acc_prev;
            let (rate, live) = if d_off >= 3.0 && d_acc >= 0.0 {
                ((d_acc / d_off).clamp(0.0, 1.0) as f32, true)
            } else if off_cur > 0.0 {
                ((acc_cur / off_cur).clamp(0.0, 1.0) as f32, false)
            } else {
                (0.0, false)
            };
            mtp_depths.push(MtpDepthStat {
                depth: d,
                rate,
                live,
            });
        }

        let acc_drafts = sc
            .get("flare_accepted_draft_tokens_total")
            .copied()
            .unwrap_or(0.0);
        let ver_drafts = sc
            .get("flare_verification_draft_tokens_total")
            .copied()
            .unwrap_or(0.0);
        let draft_rounds = sc
            .get("flare_draft_request_rounds_total")
            .copied()
            .unwrap_or(0.0);

        let kv_total = sc.get("flare_total_kv_tokens").copied().unwrap_or(0.0);
        let kv_free = sc.get("flare_free_kv_tokens").copied().unwrap_or(0.0);
        let kv_cached = sc.get("flare_cached_kv_tokens").copied().unwrap_or(0.0);
        let kv_active = (kv_total - kv_free - kv_cached).max(0.0);

        let lookups = sc.get("flare_cache_lookups_total").copied().unwrap_or(0.0);
        let hits = sc.get("flare_cache_hits_total").copied().unwrap_or(0.0);

        let mut graphs: Vec<(String, f64)> = lb
            .get("flare_graph_launches_total")
            .map(|series| {
                series
                    .iter()
                    .filter_map(|(lbls, v)| {
                        (*v > 0.0).then(|| lbls.get("kind").cloned().map(|k| (k, *v)))?
                    })
                    .collect()
            })
            .unwrap_or_default();
        graphs.sort_by(|a, b| b.1.total_cmp(&a.1));

        let active_reqs = sc.get("flare_active_requests").copied().unwrap_or(0.0) as u64;
        let free_slots = sc.get("flare_free_request_slots").copied().unwrap_or(0.0) as u64;
        let max_conc = self
            .model_info
            .max_concurrency
            .unwrap_or(active_reqs + free_slots);

        let ttft_samples = sc
            .get("flare_first_response_samples")
            .copied()
            .unwrap_or(0.0);
        let ttft_ms = if ttft_samples > 0.0 {
            sc.get("flare_first_response_median_seconds")
                .map(|s| s * 1000.0)
        } else {
            None
        };

        let snap = FlareSnapshot {
            url: ep.url,
            endpoint_count: self.endpoints.len(),
            endpoint_idx: self.selected_idx,
            model: self.model_info.clone(),
            uptime_s: sc.get("flare_uptime_seconds").copied(),
            active_reqs,
            max_conc,
            pending_reqs: sc.get("flare_pending_requests").copied().unwrap_or(0.0) as u64,
            completed_reqs: sc
                .get("flare_requests_completed_total")
                .copied()
                .unwrap_or(0.0) as u64,
            cancelled_reqs: sc
                .get("flare_requests_cancelled_total")
                .copied()
                .unwrap_or(0.0) as u64,
            live_decode_tps,
            tps_1m: sc
                .get("flare_generated_tokens_last_minute")
                .copied()
                .unwrap_or(0.0)
                / 60.0,
            live_prefill_tps,
            prefill_total: sc.get("flare_prefill_tokens_total").copied().unwrap_or(0.0),
            generated_total: sc
                .get("flare_generated_tokens_total")
                .copied()
                .unwrap_or(0.0),
            step_ms,
            ttft_ms,
            kv_total,
            kv_active,
            kv_cached,
            cache_hit_rate: (lookups > 0.0).then_some(hits / lookups),
            cache_reused_toks: sc
                .get("flare_cache_reused_tokens_total")
                .copied()
                .unwrap_or(0.0),
            checkpoints: sc.get("flare_cached_checkpoints").copied().unwrap_or(0.0) as u64,
            host_cache_mem_bytes: sc
                .get("flare_host_cache_memory_bytes")
                .copied()
                .unwrap_or(0.0),
            host_cache_disk_bytes: sc
                .get("flare_host_cache_disk_bytes")
                .copied()
                .unwrap_or(0.0),
            host_cache_in_bps: sc
                .get("flare_host_cache_inbound_bytes_per_second")
                .copied()
                .unwrap_or(0.0),
            host_cache_out_bps: sc
                .get("flare_host_cache_outbound_bytes_per_second")
                .copied()
                .unwrap_or(0.0),
            mtp_depths,
            mtp_accept_rate: (ver_drafts > 0.0).then_some(acc_drafts / ver_drafts),
            mean_toks_per_step: (draft_rounds > 0.0).then_some(1.0 + acc_drafts / draft_rounds),
            draft_rounds: draft_rounds as u64,
            graphs,
            raw_metrics: sc.iter().map(|(k, &v)| (k.clone(), v)).collect(),
        };

        self.prev_ts = Some(now);
        self.prev_scalars = sc;
        self.prev_labeled = lb;
        self.has_snapshot = true;
        Some(snap)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_prometheus_scalars_and_labels() {
        let sample = "\
# HELP flare_active_requests Active requests
flare_active_requests 4
flare_speculative_drafts_total{depth=\"1\",source=\"mtp\",outcome=\"accepted\"} 30670
flare_host_cache_missing_tokens_bucket{le=\"64\"} 12
flare_first_response_median_seconds 7.795e-2
";
        let (sc, lb) = parse_prometheus(sample);
        assert_eq!(sc.get("flare_active_requests"), Some(&4.0));
        assert!((sc["flare_first_response_median_seconds"] - 0.07795).abs() < 1e-6);
        assert!(!lb.contains_key("flare_host_cache_missing_tokens_bucket"));
        let drafts = &lb["flare_speculative_drafts_total"];
        assert_eq!(drafts.len(), 1);
        assert_eq!(drafts[0].0.get("depth").map(String::as_str), Some("1"));
        assert_eq!(drafts[0].1, 30670.0);
    }

    #[test]
    fn parses_models_json_metadata() {
        let body = r#"{"object":"list","data":[{"id":"Example-70B-NVFP4","max_model_len":1048576,"flare":{"max_concurrency":16,"prefill_chunk_size":24576}}]}"#;
        let info = parse_models_json(body);
        assert_eq!(info.id, "Example-70B-NVFP4");
        assert_eq!(info.max_model_len, Some(1048576));
        assert_eq!(info.max_concurrency, Some(16));
        assert_eq!(info.prefill_chunk_size, Some(24576));
    }
}
