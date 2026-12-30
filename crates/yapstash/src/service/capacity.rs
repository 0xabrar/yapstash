use std::{
    fs,
    path::{Component, Path},
};

pub(super) struct Capacity {
    pub workers: usize,
    clients: usize,
}

impl Capacity {
    pub fn current() -> Self {
        let cpus = std::thread::available_parallelism().map_or(1, usize::from);
        Self::sample(cpus, Path::new("/proc"), Path::new("/sys/fs/cgroup"))
    }

    fn sample(mut cpus: usize, proc: &Path, root: &Path) -> Self {
        let read = |path: &str| fs::read_to_string(proc.join(path)).unwrap_or_default();
        let pressure = |resource| {
            read(resource).lines().find_map(|line| {
                line.strip_prefix("some avg10=")?
                    .split_whitespace()
                    .next()?
                    .parse::<f64>()
                    .ok()
                    .filter(|n| (0.0..=100.0).contains(n))
            })
        };
        let mut bytes = read("meminfo")
            .lines()
            .find_map(|line| {
                line.strip_prefix("MemAvailable:")?
                    .split_whitespace()
                    .next()?
                    .parse::<u64>()
                    .ok()?
                    .checked_mul(1024)
            })
            .unwrap_or(0);

        let groups = read("self/cgroup");
        let group = groups
            .lines()
            .find_map(|line| line.strip_prefix("0::/"))
            .map(Path::new);
        if let Some(path) =
            group.filter(|p| p.components().all(|c| matches!(c, Component::Normal(_))))
        {
            for parent in path.ancestors() {
                let dir = root.join(parent);
                if let Ok(cpu) = fs::read_to_string(dir.join("cpu.max")) {
                    let mut fields = cpu.split_whitespace();
                    if let Some(quota) = fields.next().and_then(|n| n.parse::<u64>().ok()) {
                        let period = fields
                            .next()
                            .and_then(|n| n.parse::<u64>().ok())
                            .unwrap_or(0);
                        cpus = cpus.min(quota.checked_div(period).unwrap_or(0) as usize);
                    }
                }
                let number = |key: &str| {
                    fs::read_to_string(dir.join(key))
                        .ok()?
                        .trim()
                        .parse::<u64>()
                        .ok()
                };
                if let Some(limit) = ["memory.high", "memory.max"]
                    .into_iter()
                    .filter_map(number)
                    .min()
                {
                    bytes = bytes
                        .min(number("memory.current").map_or(0, |used| limit.saturating_sub(used)));
                }
            }
        }

        const AVAILABLE_BYTES_PER_WORKER: u64 = 1 << 30;
        let cpu_divisor = if pressure("pressure/cpu").is_some_and(|p| p < 10.0) {
            2
        } else {
            3
        };
        let workers = if pressure("pressure/memory").is_some_and(|p| p < 1.0) {
            (cpus / cpu_divisor)
                .min((bytes / AVAILABLE_BYTES_PER_WORKER) as usize)
                .clamp(1, u8::MAX as usize)
        } else {
            1
        };
        Self {
            workers,
            clients: workers.isqrt(),
        }
    }

    pub fn grant(&self, active: usize, charged: usize) -> Option<u8> {
        let slots = self.clients.saturating_sub(active);
        let free = self.workers.saturating_sub(charged);
        (slots > 0 && free > 0).then(|| free.div_ceil(slots) as u8)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn large_hosts_cannot_wrap_the_last_grant() -> std::io::Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        fs::create_dir(root.join("pressure"))?;
        fs::write(root.join("pressure/cpu"), "some avg10=0.00")?;
        fs::write(root.join("pressure/memory"), "some avg10=0.00")?;
        fs::write(root.join("meminfo"), "MemAvailable: 1073741824 kB")?;
        let capacity = Capacity::sample(2048, root, root);
        assert_eq!(capacity.grant(14, 14), Some(241));
        assert_eq!(capacity.grant(14, 255), None);
        Ok(())
    }

    #[test]
    fn admission_tracks_pressure_and_parent_limits() -> std::io::Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        let sample = || Capacity::sample(24, root, root);
        assert_eq!(sample().grant(0, 0), Some(1));
        fs::create_dir_all(root.join("self"))?;
        fs::create_dir_all(root.join("pressure"))?;
        fs::create_dir_all(root.join("parent/child"))?;
        fs::write(root.join("self/cgroup"), "0::/parent/child")?;
        fs::write(root.join("meminfo"), "MemAvailable: 33554432 kB")?;
        fs::write(root.join("pressure/cpu"), "some avg10=0.00")?;
        fs::write(root.join("pressure/memory"), "some avg10=0.00")?;
        fs::write(root.join("parent/child/memory.max"), "max")?;
        assert_eq!(sample().grant(0, 0), Some(4));
        assert_eq!(sample().grant(3, 3), None);
        assert_eq!(Capacity::sample(2, root, root).grant(0, 0), Some(1));
        fs::write(root.join("parent/cpu.max"), "1200000 100000")?;
        assert_eq!(sample().grant(1, 4), Some(2));
        fs::write(root.join("pressure/cpu"), "some avg10=10.00")?;
        assert_eq!(sample().grant(1, 4), None);
        fs::write(root.join("parent/memory.max"), "8589934592")?;
        assert_eq!(sample().grant(0, 0), Some(1));
        fs::write(root.join("parent/memory.high"), "4294967296")?;
        fs::write(root.join("parent/memory.current"), "4000000000")?;
        assert_eq!(sample().grant(0, 0), Some(1));
        fs::write(root.join("parent/memory.current"), "0")?;
        assert_eq!(sample().grant(0, 0), Some(2));
        fs::write(root.join("pressure/memory"), "some avg10=1.00")?;
        assert_eq!(sample().grant(1, 2), None);
        fs::write(root.join("pressure/memory"), "some avg10=0.00")?;
        assert_eq!(sample().grant(1, 2), Some(2));
        fs::write(root.join("meminfo"), "MemAvailable: 512000 kB")?;
        assert_eq!(sample().grant(0, 0), Some(1));
        Ok(())
    }
}
