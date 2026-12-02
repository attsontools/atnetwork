use std::future::Future;
use std::pin::Pin;
use std::process::Stdio;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use regex::Regex;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::Command;

use crate::protocol::{
    PingParams, ServiceError, NETWORK_PING_START_FAILED, NETWORK_PING_TIMEOUT,
    NETWORK_REQUEST_CANCELLED,
};

pub const OUTPUT_LIMIT: usize = 64 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PingPlatform {
    Macos,
    Linux,
    Windows,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PingInvocation {
    pub program: String,
    pub args: Vec<String>,
    pub deadline: Duration,
    pub output_limit: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PingProcessOutput {
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PingRunError {
    Start,
    Timeout,
    Cancelled,
}

pub trait PingRunner: Send + Sync {
    fn run<'a>(
        &'a self,
        invocation: PingInvocation,
    ) -> Pin<Box<dyn Future<Output = Result<PingProcessOutput, PingRunError>> + Send + 'a>>;
}

pub struct SystemPingRunner;

impl PingRunner for SystemPingRunner {
    fn run<'a>(
        &'a self,
        invocation: PingInvocation,
    ) -> Pin<Box<dyn Future<Output = Result<PingProcessOutput, PingRunError>> + Send + 'a>> {
        Box::pin(async move {
            let mut child = Command::new(&invocation.program)
                .args(&invocation.args)
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .kill_on_drop(true)
                .spawn()
                .map_err(|_| PingRunError::Start)?;
            let stdout = child.stdout.take().ok_or(PingRunError::Start)?;
            let stderr = child.stderr.take().ok_or(PingRunError::Start)?;
            let remaining = Arc::new(AtomicUsize::new(invocation.output_limit));
            let mut stdout_task = tokio::spawn(read_capped(stdout, remaining.clone()));
            let mut stderr_task = tokio::spawn(read_capped(stderr, remaining));
            let completion = tokio::time::timeout(invocation.deadline, async {
                child.wait().await.map_err(|_| PingRunError::Start)?;
                let stdout = (&mut stdout_task)
                    .await
                    .map_err(|_| PingRunError::Cancelled)??;
                let stderr = (&mut stderr_task)
                    .await
                    .map_err(|_| PingRunError::Cancelled)??;
                Ok(PingProcessOutput { stdout, stderr })
            })
            .await;
            match completion {
                Ok(result) => result,
                Err(_) => {
                    // Descendants can retain pipe handles after the direct child is killed.
                    stdout_task.abort();
                    stderr_task.abort();
                    let _ = child.kill().await;
                    let _ = child.wait().await;
                    Err(PingRunError::Timeout)
                }
            }
        })
    }
}

async fn read_capped<R: AsyncRead + Unpin>(
    mut reader: R,
    remaining: Arc<AtomicUsize>,
) -> Result<Vec<u8>, PingRunError> {
    let mut stored = Vec::new();
    let mut buffer = [0_u8; 8192];
    loop {
        let read = reader
            .read(&mut buffer)
            .await
            .map_err(|_| PingRunError::Cancelled)?;
        if read == 0 {
            break;
        }
        let take = reserve_capacity(&remaining, read);
        stored.extend_from_slice(&buffer[..take]);
    }
    Ok(stored)
}

fn reserve_capacity(remaining: &AtomicUsize, requested: usize) -> usize {
    let mut available = remaining.load(Ordering::Acquire);
    loop {
        let take = available.min(requested);
        match remaining.compare_exchange_weak(
            available,
            available - take,
            Ordering::AcqRel,
            Ordering::Acquire,
        ) {
            Ok(_) => return take,
            Err(actual) => available = actual,
        }
    }
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PingResponse {
    pub raw_output: String,
    pub transmitted: Option<u32>,
    pub received: Option<u32>,
    pub loss_percent: Option<f32>,
    pub min_ms: Option<f32>,
    pub avg_ms: Option<f32>,
    pub max_ms: Option<f32>,
}

pub fn ping_arguments(
    platform: PingPlatform,
    host: &str,
    count: u32,
    timeout_seconds: u32,
) -> Vec<String> {
    match platform {
        PingPlatform::Macos => vec![
            "-c".into(),
            count.to_string(),
            "-W".into(),
            (timeout_seconds * 1000).to_string(),
            host.into(),
        ],
        PingPlatform::Linux => vec![
            "-c".into(),
            count.to_string(),
            "-W".into(),
            timeout_seconds.to_string(),
            host.into(),
        ],
        PingPlatform::Windows => vec![
            "-n".into(),
            count.to_string(),
            "-w".into(),
            (timeout_seconds * 1000).to_string(),
            host.into(),
        ],
    }
}

pub async fn run_ping_with_runner(
    request: &PingParams,
    runner: &dyn PingRunner,
    platform: PingPlatform,
) -> Result<PingResponse, ServiceError> {
    let output = runner
        .run(PingInvocation {
            program: "ping".into(),
            args: ping_arguments(
                platform,
                &request.host,
                request.count,
                request.timeout_seconds,
            ),
            deadline: Duration::from_secs(
                u64::from(request.count) * u64::from(request.timeout_seconds) + 5,
            ),
            output_limit: OUTPUT_LIMIT,
        })
        .await
        .map_err(map_run_error)?;
    let mut combined = output.stdout;
    combined.extend_from_slice(&output.stderr);
    combined.truncate(OUTPUT_LIMIT);
    let raw_output = String::from_utf8_lossy(&combined).into_owned();
    let mut response = parse_ping_output(&raw_output);
    response.raw_output = raw_output;
    Ok(response)
}

pub async fn run_ping(request: &PingParams) -> Result<PingResponse, ServiceError> {
    run_ping_with_runner(request, &SystemPingRunner, current_platform()).await
}

fn map_run_error(error: PingRunError) -> ServiceError {
    match error {
        PingRunError::Start => ServiceError::new(
            NETWORK_PING_START_FAILED,
            "Unable to start the system ping command",
        ),
        PingRunError::Timeout => ServiceError::new(
            NETWORK_PING_TIMEOUT,
            "The ping request exceeded its deadline",
        ),
        PingRunError::Cancelled => ServiceError::new(
            NETWORK_REQUEST_CANCELLED,
            "The network request was cancelled",
        ),
    }
}

fn current_platform() -> PingPlatform {
    #[cfg(target_os = "windows")]
    return PingPlatform::Windows;
    #[cfg(target_os = "macos")]
    return PingPlatform::Macos;
    #[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
    return PingPlatform::Linux;
}

pub fn parse_ping_output(output: &str) -> PingResponse {
    let mut response = PingResponse::default();
    if let Some(captures) = Regex::new(
        r"(\d+)\s+packets transmitted[^\d]+(\d+)\s+(?:packets\s+)?received[^\d]+(\d+(?:\.\d+)?)\s*%",
    )
    .ok()
    .and_then(|regex| regex.captures(output))
    {
        response.transmitted = capture(&captures, 1);
        response.received = capture(&captures, 2);
        response.loss_percent = capture(&captures, 3);
    } else if let Some(captures) = Regex::new(
        r"Sent\s*=\s*(\d+).*Received\s*=\s*(\d+).*\((\d+(?:\.\d+)?)%\s+loss\)",
    )
    .ok()
    .and_then(|regex| regex.captures(output))
    {
        response.transmitted = capture(&captures, 1);
        response.received = capture(&captures, 2);
        response.loss_percent = capture(&captures, 3);
    }
    if let Some(captures) = Regex::new(
        r"(?:round-trip|rtt)\s+min/avg/max(?:/(?:stddev|mdev))?\s*=\s*(\d+(?:\.\d+)?)/(\d+(?:\.\d+)?)/(\d+(?:\.\d+)?)",
    )
    .ok()
    .and_then(|regex| regex.captures(output))
    {
        response.min_ms = capture(&captures, 1);
        response.avg_ms = capture(&captures, 2);
        response.max_ms = capture(&captures, 3);
    } else if let Some(captures) = Regex::new(
        r"Minimum\s*=\s*(\d+(?:\.\d+)?)ms.*Maximum\s*=\s*(\d+(?:\.\d+)?)ms.*Average\s*=\s*(\d+(?:\.\d+)?)ms",
    )
    .ok()
    .and_then(|regex| regex.captures(output))
    {
        response.min_ms = capture(&captures, 1);
        response.max_ms = capture(&captures, 2);
        response.avg_ms = capture(&captures, 3);
    }
    response
}

fn capture<T: std::str::FromStr>(captures: &regex::Captures<'_>, index: usize) -> Option<T> {
    captures.get(index)?.as_str().parse().ok()
}
