use serde_json::{Value, json};
use std::{
    fs,
    path::{Component, Path},
    sync::LazyLock,
    time::Instant,
};

fn pressure_total(path: &str) -> Option<u64> {
    let text = fs::read_to_string(path).ok()?;
    text.lines()
        .find_map(|line| line.strip_prefix("some "))?
        .split_whitespace()
        .find_map(|field| field.strip_prefix("total="))?
        .parse()
        .ok()
}

fn cpu_ticks() -> Option<(u64, u64, u64)> {
    let text = fs::read_to_string("/proc/stat").ok()?;
    let mut fields = text.lines().next()?.split_whitespace();
    if fields.next()? != "cpu" {
        return None;
    }
    let mut ticks = [0u64; 8];
    for tick in &mut ticks {
        *tick = fields.next()?.parse().ok()?;
    }
    let total = ticks.into_iter().try_fold(0u64, u64::checked_add)?;
    let iowait = ticks[4];
    Some((total, total - ticks[3] - iowait, iowait))
}

fn cpu_throttle() -> Option<(String, u64, u64)> {
    let text = fs::read_to_string("/proc/self/cgroup").ok()?;
    let path = text.lines().find_map(|line| line.strip_prefix("0::"))?;
    let directory = Path::new(path);
    if !directory.is_absolute()
        || directory
            .components()
            .any(|part| part == Component::ParentDir)
    {
        return None;
    }
    let stat = Path::new("/sys/fs/cgroup")
        .join(path.trim_start_matches('/'))
        .join("cpu.stat");
    let counters = fs::read_to_string(stat).ok()?;
    let mut periods = None;
    let mut usec = None;
    for line in counters.lines() {
        let mut fields = line.split_whitespace();
        let (key, value) = (fields.next()?, fields.next()?);
        if fields.next().is_some() {
            return None;
        }
        match key {
            "nr_throttled" => periods = value.parse::<u64>().ok(),
            "throttled_usec" => usec = value.parse::<u64>().ok(),
            _ => {}
        }
    }
    Some((path.to_owned(), periods?, usec?))
}

pub fn capture_resource() -> Value {
    static CLOCK: LazyLock<Instant> = LazyLock::new(Instant::now);
    let start = *CLOCK;
    let boot_id = fs::read_to_string("/proc/sys/kernel/random/boot_id").ok();
    let ticks = cpu_ticks();
    let throttle = cpu_throttle();
    json!({
        "source": "linux_procfs",
        "monotonic_ns": start.elapsed().as_nanos() as u64,
        "boot_id": boot_id.as_deref().map(str::trim),
        "cpu_total_ticks": ticks.map(|sample| sample.0),
        "cpu_busy_ticks": ticks.map(|sample| sample.1),
        "cpu_iowait_ticks": ticks.map(|sample| sample.2),
        "cpu_pressure_usec": pressure_total("/proc/pressure/cpu"),
        "io_pressure_usec": pressure_total("/proc/pressure/io"),
        "cpu_cgroup": throttle.as_ref().map(|sample| &sample.0),
        "cpu_throttled_periods": throttle.as_ref().map(|sample| sample.1),
        "cpu_throttled_usec": throttle.as_ref().map(|sample| sample.2),
    })
}

pub fn classify_resource(before: &Value, after: &Value) -> Option<&'static str> {
    let delta = |key: &str| {
        after[key]
            .as_u64()?
            .checked_sub(before[key].as_u64()?)
            .map(u128::from)
    };
    if before["source"] != "linux_procfs"
        || after["source"] != "linux_procfs"
        || before["boot_id"].as_str().is_none_or(str::is_empty)
        || before["boot_id"] != after["boot_id"]
    {
        return None;
    }

    let (
        Some(elapsed),
        Some(total),
        Some(busy),
        Some(iowait),
        Some(cpu_pressure),
        Some(io_pressure),
    ) = (
        delta("monotonic_ns"),
        delta("cpu_total_ticks"),
        delta("cpu_busy_ticks"),
        delta("cpu_iowait_ticks"),
        delta("cpu_pressure_usec"),
        delta("io_pressure_usec"),
    )
    else {
        return None;
    };
    if elapsed == 0
        || total == 0
        || busy + iowait > total
        || cpu_pressure.max(io_pressure) * 1000 > elapsed
    {
        return None;
    }
    let cgroup = before["cpu_cgroup"]
        .as_str()
        .filter(|path| !path.is_empty())?;
    if after["cpu_cgroup"] != cgroup {
        return None;
    }
    let periods = delta("cpu_throttled_periods")?;
    let throttled = delta("cpu_throttled_usec")?;
    let cpu = cpu_pressure * 10_000 >= elapsed
        && (busy * 10 >= total * 9 || (periods > 0 && throttled * 10_000 >= elapsed));
    let disk = io_pressure * 10_000 >= elapsed && iowait * 20 >= total;
    Some(match (cpu, disk) {
        (true, false) => "cpu",
        (false, true) => "disk",
        _ => "unknown",
    })
}
