use anyhow::{Context, Result, bail};
use std::{
    env,
    io::{BufRead, BufReader},
    path::PathBuf,
    process::{Child, Command, Stdio},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

pub struct Bridge(Child);

impl Bridge {
    pub fn start(channels: &[String]) -> Result<Self> {
        let launcher = env::var_os("TERMTASTIC_MC_BRIDGE")
            .map(PathBuf::from)
            .or_else(|| env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/bin/termtastic-mc-bridge")))
            .context("Set TERMTASTIC_MC_BRIDGE to your uConsole bridge launcher")?;
        let mut command = Command::new(&launcher);
        command
            .arg("--managed")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
        for channel in channels {
            command.arg("--channel").arg(channel);
        }
        let mut bridge = Self(
            command
                .spawn()
                .with_context(|| format!("Starting {}. See the uConsole setup in the README", launcher.display()))?,
        );
        let stderr = bridge.0.stderr.take().context("Missing bridge output pipe")?;
        let (sender, output) = mpsc::channel();
        thread::spawn(move || {
            let mut starting = true;
            for line in BufReader::new(stderr).lines().map_while(std::result::Result::ok) {
                if starting {
                    starting = !line.contains("READY — connect with:");
                    if sender.send(line).is_err() {
                        starting = false;
                    }
                }
            }
        });

        let deadline = Instant::now() + Duration::from_secs(25);
        let mut last_line = String::new();
        while let Ok(line) = output.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            if line.contains("READY — connect with:") {
                return Ok(bridge);
            }
            last_line = line;
        }
        if let Some(status) = bridge.0.try_wait()? {
            bail!("AIO bridge exited ({status}). {last_line}");
        }
        bail!("AIO bridge did not become ready. {last_line}");
    }
}

impl Drop for Bridge {
    fn drop(&mut self) {
        // The managed launcher treats EOF as a request to shut down the radio.
        drop(self.0.stdin.take());
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            match self.0.try_wait() {
                Ok(Some(_)) => return,
                Ok(None) => thread::sleep(Duration::from_millis(50)),
                Err(_) => break,
            }
        }
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
