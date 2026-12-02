use std::future::Future;
use std::pin::Pin;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use atnetwork::diagnostics::ping::{
    parse_ping_output, ping_arguments, run_ping_with_runner, PingInvocation, PingPlatform,
    PingProcessOutput, PingRunError, PingRunner, SystemPingRunner, OUTPUT_LIMIT,
};
use atnetwork::protocol::PingParams;

struct FakeRunner {
    invocations: Mutex<Vec<PingInvocation>>,
    output: PingProcessOutput,
}

impl PingRunner for FakeRunner {
    fn run<'a>(
        &'a self,
        invocation: PingInvocation,
    ) -> Pin<Box<dyn Future<Output = Result<PingProcessOutput, PingRunError>> + Send + 'a>> {
        self.invocations.lock().unwrap().push(invocation);
        let output = self.output.clone();
        Box::pin(async move { Ok(output) })
    }
}

#[test]
fn parses_macos_linux_and_windows_summaries() {
    let macos = parse_ping_output(
        "4 packets transmitted, 4 packets received, 0.0% packet loss\n\
         round-trip min/avg/max/stddev = 12.345/23.456/34.567/1.234 ms",
    );
    assert_eq!((macos.transmitted, macos.received), (Some(4), Some(4)));
    assert_eq!(
        (macos.min_ms, macos.avg_ms, macos.max_ms),
        (Some(12.345), Some(23.456), Some(34.567))
    );

    let linux = parse_ping_output(
        "5 packets transmitted, 5 received, 0% packet loss\n\
         rtt min/avg/max/mdev = 12.100/13.500/14.900/0.900 ms",
    );
    assert_eq!((linux.transmitted, linux.received), (Some(5), Some(5)));
    assert_eq!(
        (linux.min_ms, linux.avg_ms, linux.max_ms),
        (Some(12.1), Some(13.5), Some(14.9))
    );

    let windows = parse_ping_output(
        "Packets: Sent = 4, Received = 3, Lost = 1 (25% loss),\n\
         Minimum = 10ms, Maximum = 30ms, Average = 20ms",
    );
    assert_eq!((windows.transmitted, windows.received), (Some(4), Some(3)));
    assert_eq!(windows.loss_percent, Some(25.0));
    assert_eq!(
        (windows.min_ms, windows.avg_ms, windows.max_ms),
        (Some(10.0), Some(20.0), Some(30.0))
    );

    let missing = parse_ping_output("PING example.com\nrequest timeout");
    assert_eq!(
        (missing.transmitted, missing.received, missing.avg_ms),
        (None, None, None)
    );
}

#[test]
fn builds_platform_argument_arrays_without_a_shell() {
    assert_eq!(
        ping_arguments(PingPlatform::Macos, "example.com", 4, 2),
        vec!["-c", "4", "-W", "2000", "example.com"]
    );
    assert_eq!(
        ping_arguments(PingPlatform::Linux, "example.com", 4, 2),
        vec!["-c", "4", "-W", "2", "example.com"]
    );
    assert_eq!(
        ping_arguments(PingPlatform::Windows, "example.com", 4, 2),
        vec!["-n", "4", "-w", "2000", "example.com"]
    );
}

#[tokio::test]
async fn injects_a_direct_process_invocation_and_caps_combined_output() {
    let runner = FakeRunner {
        invocations: Mutex::new(Vec::new()),
        output: PingProcessOutput {
            stdout: vec![b'a'; OUTPUT_LIMIT],
            stderr: vec![b'b'; OUTPUT_LIMIT],
        },
    };
    let request = PingParams {
        host: "example.com".into(),
        count: 4,
        timeout_seconds: 2,
    };

    let result = run_ping_with_runner(&request, &runner, PingPlatform::Linux)
        .await
        .expect("fake ping succeeds");

    assert_eq!(result.raw_output.len(), OUTPUT_LIMIT);
    let invocations = runner.invocations.lock().unwrap();
    let invocation = &invocations[0];
    assert_eq!(invocation.program, "ping");
    assert_eq!(invocation.args, vec!["-c", "4", "-W", "2", "example.com"]);
    assert_eq!(invocation.deadline, Duration::from_secs(13));
    assert_eq!(invocation.output_limit, OUTPUT_LIMIT);
    assert!(!invocation
        .args
        .iter()
        .any(|value| value == "-c example.com"));
}

#[cfg(unix)]
#[tokio::test]
async fn terminates_a_process_at_the_deadline() {
    use std::os::unix::fs::PermissionsExt;

    let directory = tempfile::tempdir().unwrap();
    let executable = directory.path().join("slow-ping");
    std::fs::write(&executable, "#!/bin/sh\nsleep 5 &\nwait\n").unwrap();
    let mut permissions = std::fs::metadata(&executable).unwrap().permissions();
    permissions.set_mode(0o755);
    std::fs::set_permissions(&executable, permissions).unwrap();

    let start = Instant::now();
    let error = SystemPingRunner
        .run(PingInvocation {
            program: executable.display().to_string(),
            args: Vec::new(),
            deadline: Duration::from_millis(50),
            output_limit: OUTPUT_LIMIT,
        })
        .await
        .expect_err("process must time out");

    assert!(matches!(error, PingRunError::Timeout));
    assert!(start.elapsed() < Duration::from_secs(2));
}
