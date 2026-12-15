//! Execute the shipped JS observers against native API doubles and real sockets.

#[test]
fn observer_javascript_regressions() {
    use std::{
        io::Read as _,
        process::{Command, Stdio},
        time::{Duration, Instant},
    };
    let mut child =
        Command::new(std::env::var_os("OCTARIUM_NODE_PATH").unwrap_or_else(|| "node".into()))
            .arg("--test")
            .arg(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/tests/node/observers.test.mjs"
            ))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("could not start Node observer regression tests");
    // Drain both streams even after the diagnostic limit, so a verbose failure
    // cannot fill a pipe and deadlock the test process.
    let drain = |mut pipe: Box<dyn std::io::Read + Send>| {
        std::thread::spawn(move || {
            let mut bytes = Vec::new();
            let mut buffer = [0; 8192];
            loop {
                let count = pipe.read(&mut buffer).expect("could not read Node tests");
                if count == 0 {
                    return bytes;
                }
                let retained = count.min((1024 * 1024_usize).saturating_sub(bytes.len()));
                bytes.extend_from_slice(&buffer[..retained]);
            }
        })
    };
    let stdout = drain(Box::new(child.stdout.take().expect("piped stdout")));
    let stderr = drain(Box::new(child.stderr.take().expect("piped stderr")));
    let deadline = Instant::now() + Duration::from_secs(30);
    let mut timed_out = false;
    loop {
        if child
            .try_wait()
            .expect("could not poll Node tests")
            .is_some()
        {
            break;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            timed_out = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let status = child.wait().expect("could not collect Node tests");
    let stdout = stdout.join().expect("Node stdout reader failed");
    let stderr = stderr.join().expect("Node stderr reader failed");
    assert!(
        !timed_out && status.success(),
        "Node observer tests failed (timed out: {timed_out}): {}\n{}",
        String::from_utf8_lossy(&stdout),
        String::from_utf8_lossy(&stderr)
    );
}
