//! Asynchronous network diagnostics (host latency, jitter, packet loss, TCP RTT, and download
//! speed) for diagnosing Moonlight streaming and LAN/Wi-Fi performance.

use std::process::Stdio;
use std::time::{Duration, Instant};

use tokio::net::TcpStream;
use tokio::process::Command;

use crate::moonlight::wol::MOONLIGHT_HTTP_PORT;

const FALLBACK_PING_TARGET: &str = "1.1.1.1";
const SPEED_TEST_URL_10MB: &str = "https://speed.cloudflare.com/__down?bytes=10000000";
const SPEED_TEST_URL_5MB: &str = "https://speed.cloudflare.com/__down?bytes=5000000";
const SPEED_UPLOAD_URL: &str = "https://speed.cloudflare.com/__up";
const SPEED_UPLOAD_BYTES_PRIMARY: usize = 4 * 1024 * 1024;
const SPEED_UPLOAD_BYTES_FALLBACK: usize = 1024 * 1024;
const TCP_PROBE_COUNT: usize = 6;
const TCP_PROBE_TIMEOUT: Duration = Duration::from_millis(1200);

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Overall streaming-readiness classification derived from latency, jitter, and packet loss.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NetworkQuality {
    /// Low latency, minimal jitter, zero packet loss — ready for 4K / 120 FPS streaming.
    Excellent,
    /// Solid connection suitable for smooth 1080p 60 FPS streaming.
    Good,
    /// Elevated latency, jitter, or minor packet loss — may stutter at high bitrates.
    Fair,
    /// Unreachable target or severe packet loss / latency.
    Poor,
}

impl NetworkQuality {
    /// Human-readable label shown in the diagnostics summary card.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Excellent => "Excellent",
            Self::Good => "Good",
            Self::Fair => "Fair",
            Self::Poor => "Poor",
        }
    }
}

/// Complete diagnostics report displayed in `Settings -> Network -> Network Diagnostics`.
#[derive(Debug, Clone, PartialEq)]
pub struct NetworkTestReport {
    /// Target description (e.g. `"Gaming PC (192.0.2.10)"` or `"1.1.1.1 (Internet)"`).
    pub target_label: String,
    /// Minimum round-trip latency in milliseconds.
    pub ping_min_ms: Option<f32>,
    /// Average round-trip latency in milliseconds.
    pub ping_avg_ms: Option<f32>,
    /// Maximum round-trip latency in milliseconds.
    pub ping_max_ms: Option<f32>,
    /// Mean absolute consecutive RTT variation (jitter) in milliseconds.
    pub jitter_ms: Option<f32>,
    /// Packet loss percentage (`0.0..=100.0`).
    pub packet_loss_pct: Option<f32>,
    /// Whether latency/loss fell back to TCP probes because ICMP ping was blocked.
    pub used_tcp_fallback: bool,
    /// Direct Moonlight port (`47989`) TCP handshake RTT in milliseconds, if probing a host.
    pub host_tcp_rtt_ms: Option<f32>,
    /// Measured internet download throughput in Mbps (`None` for LAN-only host tests or offline).
    pub download_mbps: Option<f32>,
    /// Measured internet upload throughput in Mbps (`None` for LAN-only host tests or offline).
    pub upload_mbps: Option<f32>,
    /// Overall streaming quality grade.
    pub quality: NetworkQuality,
    /// Actionable streaming recommendation string.
    pub recommendation: String,
}

/// Parsed statistics extracted from `ping` output or TCP probe samples.
#[derive(Debug, Clone, PartialEq)]
pub struct PingStats {
    /// Minimum RTT in milliseconds.
    pub min_ms: Option<f32>,
    /// Average RTT in milliseconds.
    pub avg_ms: Option<f32>,
    /// Maximum RTT in milliseconds.
    pub max_ms: Option<f32>,
    /// Jitter (mean absolute delta between consecutive samples) in milliseconds.
    pub jitter_ms: Option<f32>,
    /// Packet loss percentage (`0.0..=100.0`).
    pub packet_loss_pct: Option<f32>,
    /// Number of successful reply samples collected.
    pub received_samples: usize,
}

/// Runs a multi-stage network diagnostic test against `host_target` (`(name, address)` if a
/// Moonlight host is configured, or `None` to test against `1.1.1.1`), emitting progress updates.
pub async fn run_network_test<F>(
    host_target: Option<(String, String)>,
    mut on_progress: F,
) -> NetworkTestReport
where
    F: FnMut(String),
{
    let (target_label, target_addr, is_moonlight_host) = match host_target {
        Some((name, addr)) if !addr.trim().is_empty() => {
            let trimmed = addr.trim().to_owned();
            let label = if name == trimmed {
                trimmed.clone()
            } else {
                format!("{name} ({trimmed})")
            };
            (label, trimmed, true)
        }
        _ => (
            format!("{FALLBACK_PING_TARGET} (Internet)"),
            FALLBACK_PING_TARGET.to_owned(),
            false,
        ),
    };

    on_progress(format!("Measuring latency & jitter to {target_label}..."));
    let icmp_stats = run_icmp_ping(&target_addr).await;

    let tcp_port = if is_moonlight_host {
        MOONLIGHT_HTTP_PORT
    } else {
        443
    };
    on_progress(format!(
        "Checking TCP handshake latency ({target_addr}:{tcp_port})..."
    ));
    let tcp_stats = run_tcp_probes(&target_addr, tcp_port).await;

    let (primary, used_tcp_fallback) = match icmp_stats {
        Some(stats) if stats.received_samples > 0 => (stats, false),
        _ if tcp_stats.received_samples > 0 => (tcp_stats.clone(), true),
        Some(stats) => (stats, false),
        None => (tcp_stats.clone(), true),
    };

    let host_tcp_rtt_ms = if is_moonlight_host {
        tcp_stats.avg_ms
    } else {
        None
    };

    let (download_mbps, upload_mbps) = if is_moonlight_host {
        (None, None)
    } else {
        on_progress("Testing internet download speed...".to_owned());
        let dl = measure_download_mbps().await;
        on_progress("Testing internet upload speed...".to_owned());
        let ul = measure_upload_mbps().await;
        (dl, ul)
    };

    let (quality, recommendation) = evaluate_network_quality(
        primary.avg_ms,
        primary.jitter_ms,
        primary.packet_loss_pct,
        download_mbps,
        is_moonlight_host,
    );

    NetworkTestReport {
        target_label,
        ping_min_ms: primary.min_ms,
        ping_avg_ms: primary.avg_ms,
        ping_max_ms: primary.max_ms,
        jitter_ms: primary.jitter_ms,
        packet_loss_pct: primary.packet_loss_pct,
        used_tcp_fallback,
        host_tcp_rtt_ms,
        download_mbps,
        upload_mbps,
        quality,
        recommendation,
    }
}

/// Computes `min`, `avg`, `max`, and consecutive-sample jitter from raw RTT samples (ms).
#[must_use]
pub fn compute_rtt_stats(samples: &[f32], sent_count: usize) -> PingStats {
    let received = samples.len();
    let loss = if sent_count == 0 {
        None
    } else {
        #[expect(
            clippy::cast_precision_loss,
            reason = "probe counts are small integers (<= 100)"
        )]
        let pct = ((sent_count.saturating_sub(received)) as f32 / sent_count as f32) * 100.0;
        Some(pct.clamp(0.0, 100.0))
    };

    if samples.is_empty() {
        return PingStats {
            min_ms: None,
            avg_ms: None,
            max_ms: None,
            jitter_ms: None,
            packet_loss_pct: loss,
            received_samples: 0,
        };
    }

    let mut min_v = f32::INFINITY;
    let mut max_v = f32::NEG_INFINITY;
    let mut sum = 0.0_f32;
    for &s in samples {
        min_v = min_v.min(s);
        max_v = max_v.max(s);
        sum += s;
    }
    #[expect(clippy::cast_precision_loss, reason = "sample count is small (<= 100)")]
    let avg_v = sum / samples.len() as f32;

    let jitter = if samples.len() >= 2 {
        let delta_sum: f32 = samples.windows(2).map(|w| (w[1] - w[0]).abs()).sum();
        #[expect(clippy::cast_precision_loss, reason = "sample count is small (<= 100)")]
        Some(delta_sum / (samples.len() - 1) as f32)
    } else {
        Some(0.0)
    };

    PingStats {
        min_ms: Some(min_v),
        avg_ms: Some(avg_v),
        max_ms: Some(max_v),
        jitter_ms: jitter,
        packet_loss_pct: loss,
        received_samples: received,
    }
}

/// Parses Linux (`iputils-ping`) or Windows `ping` stdout into [`PingStats`].
#[must_use]
pub fn parse_ping_output(stdout: &str) -> PingStats {
    let mut samples = Vec::new();
    let mut loss_pct: Option<f32> = None;

    for line in stdout.lines() {
        if let Some(rtt) = extract_ping_time_ms(line) {
            samples.push(rtt);
        }
        if loss_pct.is_none()
            && let Some(parsed_loss) = extract_packet_loss_pct(line)
        {
            loss_pct = Some(parsed_loss);
        }
    }

    let mut stats = compute_rtt_stats(&samples, samples.len());
    if let Some(parsed_loss) = loss_pct {
        stats.packet_loss_pct = Some(parsed_loss);
    } else if samples.is_empty() {
        stats.packet_loss_pct = Some(100.0);
    }
    stats
}

fn extract_ping_time_ms(line: &str) -> Option<f32> {
    let lower = line.to_ascii_lowercase();
    for marker in ["time=", "time<"] {
        if let Some(idx) = lower.find(marker) {
            let after = &lower[idx + marker.len()..];
            let num_end = after
                .find(|c: char| !c.is_ascii_digit() && c != '.')
                .unwrap_or(after.len());
            if num_end > 0
                && let Ok(val) = after[..num_end].parse::<f32>()
            {
                return Some(val);
            }
        }
    }
    None
}

fn extract_packet_loss_pct(line: &str) -> Option<f32> {
    let lower = line.to_ascii_lowercase();
    if !lower.contains("loss") {
        return None;
    }
    let pct_idx = lower.find('%')?;
    let prefix = &lower[..pct_idx];
    let start = prefix
        .rfind(|c: char| !c.is_ascii_digit() && c != '.')
        .map_or(0, |i| i + 1);
    prefix[start..]
        .parse::<f32>()
        .ok()
        .map(|v| v.clamp(0.0, 100.0))
}

/// Parses `curl -w '%{speed_download}'` bytes-per-second output into megabits per second (Mbps).
#[must_use]
pub fn parse_curl_speed_mbps(stdout: &str) -> Option<f32> {
    let bytes_per_sec = stdout.trim().parse::<f64>().ok()?;
    if !bytes_per_sec.is_finite() || bytes_per_sec <= 0.0 {
        return None;
    }
    #[expect(
        clippy::cast_possible_truncation,
        reason = "network throughput in Mbps fits cleanly in f32 precision"
    )]
    let mbps = (bytes_per_sec * 8.0 / 1_000_000.0) as f32;
    Some(mbps)
}

/// Evaluates [`NetworkQuality`] and produces a concise streaming recommendation.
#[must_use]
pub fn evaluate_network_quality(
    avg_ms: Option<f32>,
    jitter_ms: Option<f32>,
    loss_pct: Option<f32>,
    download_mbps: Option<f32>,
    is_lan_host: bool,
) -> (NetworkQuality, String) {
    let Some(avg) = avg_ms else {
        return (
            NetworkQuality::Poor,
            "Target unreachable — check host power, IP address, or Wi-Fi connection".to_owned(),
        );
    };

    let jitter = jitter_ms.unwrap_or(0.0);
    let loss = loss_pct.unwrap_or(0.0);

    if loss >= 5.0 || avg >= 60.0 || jitter >= 20.0 {
        return (
            NetworkQuality::Poor,
            "High latency, jitter, or packet loss — switch to Ethernet or 5 GHz Wi-Fi".to_owned(),
        );
    }

    if loss > 0.5 || avg >= 20.0 || jitter >= 6.0 {
        return (
            NetworkQuality::Fair,
            "Playable at 1080p 60 FPS (15–25 Mbps); minor Wi-Fi interference detected".to_owned(),
        );
    }

    let speed_ok_4k = is_lan_host || download_mbps.is_none_or(|m| m >= 60.0);
    if avg <= 5.0 && jitter <= 2.0 && loss <= 0.01 && speed_ok_4k {
        return (
            NetworkQuality::Excellent,
            "Ready for 4K 60 FPS / 1440p 120 FPS low-latency streaming".to_owned(),
        );
    }

    (
        NetworkQuality::Good,
        "Smooth 1080p 60 FPS / 1440p 60 FPS streaming ready".to_owned(),
    )
}

async fn run_icmp_ping(target: &str) -> Option<PingStats> {
    if target.is_empty()
        || target.starts_with('-')
        || target.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return None;
    }
    let mut cmd = Command::new("ping");
    #[cfg(windows)]
    {
        cmd.args(["-n", "8", "-w", "1000", target]);
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    #[cfg(not(windows))]
    {
        cmd.args(["-c", "10", "-i", "0.2", "-W", "1", "--", target]);
    }
    let output = tokio::time::timeout(
        Duration::from_secs(12),
        cmd.stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .output(),
    )
    .await
    .ok()?
    .ok()?;

    let stdout = String::from_utf8_lossy(&output.stdout);
    if stdout.trim().is_empty() {
        return None;
    }
    Some(parse_ping_output(&stdout))
}

async fn run_tcp_probes(address: &str, port: u16) -> PingStats {
    let mut samples = Vec::with_capacity(TCP_PROBE_COUNT);
    for _ in 0..TCP_PROBE_COUNT {
        let start = Instant::now();
        if matches!(
            tokio::time::timeout(TCP_PROBE_TIMEOUT, TcpStream::connect((address, port))).await,
            Ok(Ok(_))
        ) {
            samples.push(start.elapsed().as_secs_f32() * 1000.0);
        }
        tokio::time::sleep(Duration::from_millis(80)).await;
    }
    compute_rtt_stats(&samples, TCP_PROBE_COUNT)
}

async fn measure_download_mbps() -> Option<f32> {
    for url in [SPEED_TEST_URL_10MB, SPEED_TEST_URL_5MB] {
        let mut cmd = Command::new("curl");
        cmd.args([
            "-fsS",
            "--max-time",
            "8",
            "-o",
            if cfg!(windows) { "NUL" } else { "/dev/null" },
            "-w",
            "%{speed_download}",
            url,
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
        #[cfg(windows)]
        cmd.creation_flags(CREATE_NO_WINDOW);

        if let Ok(Ok(output)) = tokio::time::timeout(Duration::from_secs(10), cmd.output()).await
            && output.status.success()
        {
            let stdout = String::from_utf8_lossy(&output.stdout);
            if let Some(mbps) = parse_curl_speed_mbps(&stdout) {
                return Some(mbps);
            }
        }
    }
    None
}

async fn measure_upload_mbps() -> Option<f32> {
    use tokio::io::AsyncWriteExt;

    for size_bytes in [SPEED_UPLOAD_BYTES_PRIMARY, SPEED_UPLOAD_BYTES_FALLBACK] {
        let mut cmd = Command::new("curl");
        cmd.args([
            "-fsS",
            "--max-time",
            "8",
            "-X",
            "POST",
            "--data-binary",
            "@-",
            "-H",
            "Content-Type: application/octet-stream",
            "-o",
            if cfg!(windows) { "NUL" } else { "/dev/null" },
            "-w",
            "%{speed_upload}",
            SPEED_UPLOAD_URL,
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
        #[cfg(windows)]
        cmd.creation_flags(CREATE_NO_WINDOW);

        let Ok(mut child) = cmd.spawn() else {
            return None;
        };
        if let Some(mut stdin) = child.stdin.take() {
            let chunk = vec![0_u8; 64 * 1024];
            let mut remaining = size_bytes;
            let write_fut = async {
                while remaining > 0 {
                    let to_write = remaining.min(chunk.len());
                    if stdin.write_all(&chunk[..to_write]).await.is_err() {
                        break;
                    }
                    remaining -= to_write;
                }
                let _ = stdin.shutdown().await;
            };
            let _ = tokio::time::timeout(Duration::from_secs(8), write_fut).await;
        }
        if let Ok(Ok(output)) =
            tokio::time::timeout(Duration::from_secs(10), child.wait_with_output()).await
            && output.status.success()
        {
            let stdout = String::from_utf8_lossy(&output.stdout);
            if let Some(mbps) = parse_curl_speed_mbps(&stdout) {
                return Some(mbps);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_ping_output_extracts_linux_samples_jitter_and_loss() {
        let fixture = "\
PING 192.0.2.10 (192.0.2.10) 56(84) bytes of data.
64 bytes from 192.0.2.10: icmp_seq=1 ttl=128 time=1.20 ms
64 bytes from 192.0.2.10: icmp_seq=2 ttl=128 time=1.80 ms
64 bytes from 192.0.2.10: icmp_seq=3 ttl=128 time=1.40 ms
64 bytes from 192.0.2.10: icmp_seq=4 ttl=128 time=2.00 ms

--- 192.0.2.10 ping statistics ---
5 packets transmitted, 4 received, 20% packet loss, time 804ms
rtt min/avg/max/mdev = 1.200/1.600/2.000/0.316 ms
";
        let stats = parse_ping_output(fixture);
        assert_eq!(stats.received_samples, 4);
        assert!((stats.min_ms.unwrap() - 1.2).abs() < 0.01);
        assert!((stats.avg_ms.unwrap() - 1.6).abs() < 0.01);
        assert!((stats.max_ms.unwrap() - 2.0).abs() < 0.01);
        // Consecutive diffs: |1.8-1.2|=0.6, |1.4-1.8|=0.4, |2.0-1.4|=0.6 -> avg 0.5333
        assert!((stats.jitter_ms.unwrap() - 0.5333).abs() < 0.01);
        assert!((stats.packet_loss_pct.unwrap() - 20.0).abs() < 0.01);
    }

    #[test]
    fn parse_ping_output_extracts_windows_samples_and_loss() {
        let fixture = "\
Pinging 192.168.1.42 with 32 bytes of data:
Reply from 192.168.1.42: bytes=32 time<1ms TTL=128
Reply from 192.168.1.42: bytes=32 time=2ms TTL=128
Reply from 192.168.1.42: bytes=32 time=1ms TTL=128

Ping statistics for 192.168.1.42:
    Packets: Sent = 3, Received = 3, Lost = 0 (0% loss),
";
        let stats = parse_ping_output(fixture);
        assert_eq!(stats.received_samples, 3);
        assert!((stats.packet_loss_pct.unwrap() - 0.0).abs() < 0.01);
        assert!((stats.min_ms.unwrap() - 1.0).abs() < 0.01);
        assert!((stats.max_ms.unwrap() - 2.0).abs() < 0.01);
    }

    #[test]
    fn parse_curl_speed_mbps_converts_bytes_per_sec() {
        let mbps = parse_curl_speed_mbps("12500000.000\n").unwrap();
        assert!((mbps - 100.0).abs() < 0.01);
        assert_eq!(parse_curl_speed_mbps("0"), None);
    }

    #[test]
    fn evaluate_network_quality_grades_excellent_fair_and_poor() {
        let (q1, _) = evaluate_network_quality(Some(1.8), Some(0.4), Some(0.0), Some(320.0), true);
        assert_eq!(q1, NetworkQuality::Excellent);

        let (q2, _) = evaluate_network_quality(Some(25.0), Some(7.5), Some(1.0), Some(45.0), true);
        assert_eq!(q2, NetworkQuality::Fair);

        let (q3, _) = evaluate_network_quality(Some(4.0), Some(1.0), Some(10.0), Some(100.0), true);
        assert_eq!(q3, NetworkQuality::Poor);

        let (q4, _) = evaluate_network_quality(None, None, Some(100.0), None, true);
        assert_eq!(q4, NetworkQuality::Poor);
    }
}
