//! Static invariant test guarding non-blocking `MorinoHosts` main-thread paths.

#[test]
fn main_thread_methods_never_call_recv_timeout_outside_blocking_closures() {
    // `pairing.rs` runs discovery `recv_timeout` exclusively inside its own
    // dedicated background `morino-pair-bonjour` thread.
    let sources = [
        ("bridge/hosts.rs", include_str!("../hosts.rs")),
        ("bridge/hosts/transports.rs", include_str!("transports.rs")),
        ("bridge/hosts/updates.rs", include_str!("updates.rs")),
        ("bridge/hosts/agents.rs", include_str!("agents.rs")),
        ("bridge/hosts/profiles.rs", include_str!("profiles.rs")),
    ];
    for (name, source) in sources {
        let mut in_blocking = false;
        let mut brace_depth = 0usize;
        let mut blocking_depth = 0usize;

        for (line_no, raw_line) in source.lines().enumerate() {
            let line = raw_line.trim();
            if line.starts_with("//") {
                continue;
            }
            if line.contains("nsh_core::element::blocking(") {
                in_blocking = true;
                blocking_depth = brace_depth;
            }
            if line.contains("recv_timeout(") && !in_blocking {
                panic!(
                    "{name}:{} calls recv_timeout outside nsh_core::element::blocking: {line}",
                    line_no + 1
                );
            }
            for ch in line.chars() {
                match ch {
                    '{' => brace_depth += 1,
                    '}' => {
                        brace_depth = brace_depth.saturating_sub(1);
                        if in_blocking && brace_depth <= blocking_depth {
                            in_blocking = false;
                        }
                    }
                    _ => {}
                }
            }
        }
    }
}
