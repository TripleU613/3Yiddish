use std::{
    io::Read,
    net::IpAddr,
    process::{Command, Stdio},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

/// This computer on Tailscale, as far as the pairing needs to know.
pub(super) struct Node {
    pub(super) name: String,
    pub(super) ip: IpAddr,
    /// HTTPS certificates are switched on for the tailnet.
    pub(super) certificates: bool,
}

/// Run the `tailscale` command (or the one named in THREE_YIDDISH_TAILSCALE) without a
/// keyboard and with a deadline: it can sit waiting for a consent that nobody will give.
/// None when there is no such command. Otherwise (it succeeded, everything it printed).
pub fn run(args: &[&str], limit: Duration) -> Option<(bool, String)> {
    let program = std::env::var_os("THREE_YIDDISH_TAILSCALE").unwrap_or_else(|| "tailscale".into());
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .ok()?;
    // Read both while it runs, so a long answer never blocks it. What was said is
    // gathered in one place and taken when the command is over, without waiting for its
    // output to close: something it started may hold that open for long.
    let said = Arc::new(Mutex::new(Vec::new()));
    let readers: Vec<_> = [
        child
            .stdout
            .take()
            .map(|p| Box::new(p) as Box<dyn Read + Send>),
        child
            .stderr
            .take()
            .map(|p| Box::new(p) as Box<dyn Read + Send>),
    ]
    .into_iter()
    .flatten()
    .map(|mut pipe| {
        const MAX_OUTPUT_BYTES: usize = 1024 * 1024;
        let said = said.clone();
        std::thread::spawn(move || {
            let mut chunk = [0u8; 4096];
            while let Ok(n) = pipe.read(&mut chunk) {
                if n == 0 {
                    break;
                }
                let mut buf = said.lock().expect("tailscale output mutex poisoned");
                let room = MAX_OUTPUT_BYTES.saturating_sub(buf.len());
                if room > 0 {
                    buf.extend_from_slice(&chunk[..n.min(room)]);
                }
            }
        })
    })
    .collect();
    let deadline = Instant::now() + limit;
    let ok = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status.success(),
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(40)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                break false;
            }
        }
    };
    // Its last words, when the output closes promptly (the usual case).
    let settle = Instant::now() + Duration::from_millis(300);
    while Instant::now() < settle && readers.iter().any(|r| !r.is_finished()) {
        std::thread::sleep(Duration::from_millis(10));
    }
    let said = String::from_utf8_lossy(&said.lock().expect("tailscale output mutex poisoned"))
        .into_owned();
    Some((ok, said))
}

/// This computer's Tailscale name and address, when Tailscale is installed and connected.
pub fn node() -> Option<Node> {
    let (ok, said) = run(
        &["status", "--json", "--peers=false"],
        Duration::from_secs(5),
    )?;
    let status: serde_json::Value = serde_json::from_str(&said).ok().filter(|_| ok)?;
    if status["BackendState"] != "Running" {
        return None;
    }
    let name = status["Self"]["DNSName"].as_str()?.trim_end_matches('.');
    let ip = status["Self"]["TailscaleIPs"]
        .as_array()?
        .iter()
        .filter_map(|ip| ip.as_str()?.parse::<IpAddr>().ok())
        .find(IpAddr::is_ipv4)?;
    Some(Node {
        name: name.to_owned(),
        ip,
        certificates: !name.is_empty()
            && status["CertDomains"]
                .as_array()
                .is_some_and(|domains| !domains.is_empty()),
    })
}

/// Put the page behind Tailscale HTTPS on `https`. On failure: what the owner can do.
pub fn serve(https: u16, local: u16) -> Result<(), String> {
    let port = format!("--https={https}");
    let target = format!("http://127.0.0.1:{local}");
    if let Some((true, said)) = run(&["serve", "status", "--json"], Duration::from_secs(5))
        && taken(&said, https, &target)
    {
        return Err(format!(
            "Tailscale port {https} already serves something else, so it was left alone.\nSet another https_port under [phone] in config.toml, then pair again."
        ));
    }
    let Some((ok, said)) = run(&["serve", "--bg", &port, &target], Duration::from_secs(15)) else {
        return Err("Tailscale is not installed.".into());
    };
    if ok {
        return Ok(());
    }
    Err(advice(&said))
}

/// Does the serve config (`tailscale serve status --json`) already use this HTTPS port
/// for something that is not our page? Ours left over from a crash does not count.
pub fn taken(status: &str, https: u16, target: &str) -> bool {
    let Ok(status) = serde_json::from_str::<serde_json::Value>(status) else {
        return false;
    };
    let port = https.to_string();
    if status["TCP"].get(&port).is_none() {
        return false;
    }
    let suffix = format!(":{port}");
    let mut ours = false;
    for (host, site) in status["Web"].as_object().into_iter().flatten() {
        if !host.ends_with(&suffix) {
            continue;
        }
        for handler in site["Handlers"].as_object().into_iter().flatten() {
            if handler.1["Proxy"] != target {
                return true;
            }
            ours = true;
        }
    }
    !ours
}

/// Tailscale's refusal, as one thing to do.
pub fn advice(said: &str) -> String {
    if said.contains("--operator") || said.contains("Access denied") {
        let user = std::env::var("USER").unwrap_or_else(|_| "$USER".into());
        return format!(
            "For a secure link, allow Tailscale once, then pair again:\nsudo tailscale set --operator={user}"
        );
    }
    if let Some(link) = said
        .split_whitespace()
        .find(|word| word.starts_with("https://login.tailscale.com/"))
    {
        return format!("For a secure link, switch on Tailscale Serve, then pair again:\n{link}");
    }
    let first = said
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("it gave no answer");
    format!("Tailscale could not open a secure link: {first}")
}

/// Take the page off Tailscale again: this port's entry only, never the whole config.
pub fn unserve(https: u16) {
    let port = format!("--https={https}");
    let _ = run(&["serve", &port, "off"], Duration::from_secs(10));
}

/// This computer's address on the local network: the one it would reach the internet from.
/// Nothing is sent; connecting a UDP socket only picks the route.
pub(super) fn lan_address() -> Option<IpAddr> {
    let socket = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    socket.connect("192.0.2.1:9").ok()?;
    let ip = socket.local_addr().ok()?.ip();
    match ip {
        IpAddr::V4(v4) if v4.is_private() => Some(ip),
        _ => None,
    }
}
