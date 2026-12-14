//! Lightweight hardware polling for games without a MangoHud log: CPU clock,
//! temperature and package power from sysfs, GPU from NVML (NVIDIA) or the
//! amdgpu sysfs files, system memory from /proc/meminfo. No subprocesses.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Default)]
pub struct HwSample {
    pub cpu_mhz: Option<f64>,
    pub cpu_temp: Option<f64>,
    pub cpu_w: Option<f64>,
    pub gpu_pct: Option<f64>,
    pub gpu_mhz: Option<f64>,
    pub gpu_mem_mhz: Option<f64>,
    pub gpu_temp: Option<f64>,
    pub gpu_w: Option<f64>,
    pub vram_mb: Option<f64>,
    pub vram_total_mb: Option<f64>,
    pub sys_ram_pct: Option<f64>,
}

fn read_f(p: &Path) -> Option<f64> {
    std::fs::read_to_string(p).ok()?.trim().parse().ok()
}

/// (total, used) MB from /proc/meminfo text.
pub fn parse_meminfo(text: &str) -> Option<(f64, f64)> {
    let get = |k: &str| {
        text.lines()
            .find(|l| l.starts_with(k))
            .and_then(|l| l.split_whitespace().nth(1))
            .and_then(|v| v.parse::<f64>().ok())
    };
    let total = get("MemTotal:")?;
    let avail = get("MemAvailable:")?;
    Some((total / 1024.0, (total - avail) / 1024.0))
}

pub fn mem_total_mb() -> Option<f64> {
    parse_meminfo(&std::fs::read_to_string("/proc/meminfo").ok()?).map(|m| m.0)
}

pub fn sys_ram_pct() -> Option<f64> {
    let (t, u) = parse_meminfo(&std::fs::read_to_string("/proc/meminfo").ok()?)?;
    (t > 0.0).then(|| (u / t * 1000.0).round() / 10.0)
}

pub fn kernel() -> Option<String> {
    std::fs::read_to_string("/proc/sys/kernel/osrelease").ok().map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

struct AmdGpu {
    dev: PathBuf,
    hwmon: Option<PathBuf>,
}

pub struct Hw {
    found_at: Option<Instant>,
    cpu_temp: Option<PathBuf>,
    cpu_freq: Vec<PathBuf>,
    rapl: Option<PathBuf>,
    rapl_last: Option<(u64, Instant)>,
    amd: Option<AmdGpu>,
}

impl Default for Hw {
    fn default() -> Self {
        Self::new()
    }
}

impl Hw {
    pub fn new() -> Hw {
        Hw { found_at: None, cpu_temp: None, cpu_freq: Vec::new(), rapl: None, rapl_last: None, amd: None }
    }

    /// Find the sensor files once (and again every 10 minutes).
    fn discover(&mut self) {
        if self.found_at.is_some_and(|t| t.elapsed() < Duration::from_secs(600)) {
            return;
        }
        self.found_at = Some(Instant::now());
        // CPU temperature: k10temp / zenpower (AMD), coretemp (Intel), then generic.
        self.cpu_temp = None;
        let mut fallback = None;
        if let Ok(rd) = std::fs::read_dir("/sys/class/hwmon") {
            for e in rd.flatten() {
                let name = std::fs::read_to_string(e.path().join("name")).unwrap_or_default();
                let p = e.path().join("temp1_input");
                match name.trim() {
                    "k10temp" | "zenpower" | "coretemp" => {
                        if p.exists() {
                            self.cpu_temp = Some(p);
                            break;
                        }
                    }
                    "cpu_thermal" | "acpitz" if fallback.is_none() && p.exists() => fallback = Some(p),
                    _ => {}
                }
            }
        }
        if self.cpu_temp.is_none() {
            self.cpu_temp = fallback;
        }
        self.cpu_freq = (0..1024)
            .map(|i| PathBuf::from(format!("/sys/devices/system/cpu/cpu{i}/cpufreq/scaling_cur_freq")))
            .take_while(|p| p.exists())
            .collect();
        // Package energy counter (often root-only; then simply unavailable).
        let r = PathBuf::from("/sys/class/powercap/intel-rapl:0/energy_uj");
        self.rapl = std::fs::read_to_string(&r).is_ok().then_some(r);
        // First AMD GPU with a busy counter.
        self.amd = None;
        if let Ok(rd) = std::fs::read_dir("/sys/class/drm") {
            let mut cards: Vec<PathBuf> = rd
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with("card") && !n.contains('-')))
                .collect();
            cards.sort();
            for c in cards {
                let dev = c.join("device");
                let vendor = std::fs::read_to_string(dev.join("vendor")).unwrap_or_default();
                if vendor.trim() == "0x1002" && dev.join("gpu_busy_percent").exists() {
                    let hwmon = std::fs::read_dir(dev.join("hwmon")).ok().and_then(|mut r| r.next()).and_then(|e| e.ok()).map(|e| e.path());
                    self.amd = Some(AmdGpu { dev, hwmon });
                    break;
                }
            }
        }
    }

    fn cpu_mhz(&self) -> Option<f64> {
        if !self.cpu_freq.is_empty() {
            let v: Vec<f64> = self.cpu_freq.iter().filter_map(|p| read_f(p)).collect();
            if !v.is_empty() {
                return Some((v.iter().sum::<f64>() / v.len() as f64 / 1000.0).round());
            }
        }
        let text = std::fs::read_to_string("/proc/cpuinfo").ok()?;
        let v: Vec<f64> = text
            .lines()
            .filter(|l| l.starts_with("cpu MHz"))
            .filter_map(|l| l.split(':').nth(1)?.trim().parse().ok())
            .collect();
        (!v.is_empty()).then(|| (v.iter().sum::<f64>() / v.len() as f64).round())
    }

    fn cpu_w(&mut self) -> Option<f64> {
        let p = self.rapl.as_ref()?;
        let e: u64 = std::fs::read_to_string(p).ok()?.trim().parse().ok()?;
        let now = Instant::now();
        let prev = self.rapl_last.replace((e, now));
        let (pe, pt) = prev?;
        let dt = now.duration_since(pt).as_secs_f64();
        (e >= pe && dt > 0.2).then(|| ((e - pe) as f64 / 1e6 / dt * 10.0).round() / 10.0)
    }

    fn amd(&self, s: &mut HwSample) {
        let Some(a) = &self.amd else { return };
        s.gpu_pct = read_f(&a.dev.join("gpu_busy_percent"));
        let mb = |p: &str| read_f(&a.dev.join(p)).map(|b| (b / 1048576.0).round());
        s.vram_mb = mb("mem_info_vram_used");
        s.vram_total_mb = mb("mem_info_vram_total");
        if let Some(h) = &a.hwmon {
            s.gpu_temp = read_f(&h.join("temp1_input")).map(|v| v / 1000.0);
            s.gpu_w = read_f(&h.join("power1_average")).or_else(|| read_f(&h.join("power1_input"))).map(|v| (v / 1e5).round() / 10.0);
            s.gpu_mhz = read_f(&h.join("freq1_input")).map(|v| (v / 1e6).round());
            s.gpu_mem_mhz = read_f(&h.join("freq2_input")).map(|v| (v / 1e6).round());
        }
    }

    /// One system-wide sample. `nv` fills GPU values from NVML when present.
    pub fn poll(&mut self, nv: Option<&nvml_wrapper::Device>) -> HwSample {
        self.discover();
        let mut s = HwSample {
            cpu_mhz: self.cpu_mhz(),
            cpu_temp: self.cpu_temp.as_ref().and_then(|p| read_f(p)).map(|v| v / 1000.0),
            cpu_w: self.cpu_w(),
            sys_ram_pct: sys_ram_pct(),
            ..Default::default()
        };
        if let Some(d) = nv {
            use nvml_wrapper::enum_wrappers::device::{Clock, TemperatureSensor};
            s.gpu_pct = d.utilization_rates().ok().map(|u| u.gpu as f64);
            s.gpu_mhz = d.clock_info(Clock::Graphics).ok().map(|c| c as f64);
            s.gpu_mem_mhz = d.clock_info(Clock::Memory).ok().map(|c| c as f64);
            s.gpu_temp = d.temperature(TemperatureSensor::Gpu).ok().map(|t| t as f64);
            s.gpu_w = d.power_usage().ok().map(|mw| (mw as f64 / 100.0).round() / 10.0);
            if let Ok(m) = d.memory_info() {
                s.vram_mb = Some((m.used as f64 / 1048576.0).round());
                s.vram_total_mb = Some((m.total as f64 / 1048576.0).round());
            }
        } else {
            self.amd(&mut s);
        }
        s
    }

    /// GPU driver version without NVML: amdgpu reports none, so this is None
    /// for AMD/Intel (MangoHud's log header fills it in later).
    pub fn driver_version(nv: Option<&nvml_wrapper::Nvml>) -> Option<String> {
        if let Some(n) = nv {
            if let Ok(v) = n.sys_driver_version() {
                return Some(format!("NVIDIA {v}"));
            }
        }
        std::fs::read_to_string("/sys/module/nvidia/version").ok().map(|v| format!("NVIDIA {}", v.trim()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn meminfo() {
        let t = "MemTotal:       32768000 kB\nMemFree: 1 kB\nMemAvailable:   16384000 kB\n";
        let (total, used) = parse_meminfo(t).unwrap();
        assert_eq!(total, 32000.0);
        assert_eq!(used, 16000.0);
        // Polling works without any sensors (CI containers).
        let s = Hw::new().poll(None);
        assert!(s.sys_ram_pct.is_some());
    }
}
