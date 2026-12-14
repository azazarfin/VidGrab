use crate::{transport, updates, Config};
use serde::Deserialize;
use serde_json::{json, Value};
use std::fs::OpenOptions;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Ready {
    spike_version: u16,
    port: u16,
    pid: u32,
    #[serde(default)]
    components: Value,
}

#[cfg(unix)]
use crate::linux_process::OwnedProcess;
#[cfg(windows)]
use crate::windows::process::OwnedProcess;

#[derive(Clone)]
pub(crate) enum EngineBackend {
    Embedded(Arc<vidgrab_engine::RustEngine>),
    External { port: u16, token: String },
}

#[derive(Clone)]
pub(crate) struct EngineClient {
    pub backend: EngineBackend,
    pub base_snapshot: Value,
    pub is_embedded: bool,
}

impl EngineClient {
    pub fn request(&self, operation: &str, params: &serde_json::Map<String, Value>) -> io::Result<Value> {
        match &self.backend {
            EngineBackend::Embedded(rust_engine) => match operation {
                "status" => {
                    let mut snapshot = self.base_snapshot.clone();
                    let response = rust_engine.spike_status();
                    snapshot["jobs"] = response["jobs"].clone();
                    snapshot["downloads_active"] = response["downloads_active"].clone();
                    Ok(snapshot)
                }
                "v1.request" => Ok(rust_engine.dispatch_v1(&Value::Object(params.clone()))),
                _ => Err(io::Error::other("Unsupported engine operation")),
            },
            EngineBackend::External { port, token } => match operation {
                "status" => {
                    let mut snapshot = self.base_snapshot.clone();
                    let response = transport::engine_request(*port, token, "GET", "/spike/status", None)?;
                    snapshot["jobs"] = response["jobs"].clone();
                    snapshot["downloads_active"] = response["downloads_active"].clone();
                    Ok(snapshot)
                }
                "fixture.download" => transport::engine_request(
                    *port,
                    token,
                    "POST",
                    "/spike/fixture",
                    Some(Value::Object(params.clone())),
                ),
                "v1.request" => {
                    let timeout = if params.get("operation").and_then(Value::as_str) == Some("probes.create") {
                        transport::PROBE_ENGINE_READ_TIMEOUT
                    } else {
                        transport::DEFAULT_ENGINE_READ_TIMEOUT
                    };
                    transport::engine_request_with_timeout(
                        *port,
                        token,
                        "POST",
                        "/v1/requests",
                        Some(Value::Object(params.clone())),
                        timeout,
                    )
                }
                _ => Err(io::Error::other("Unsupported engine operation")),
            },
        }
    }
}

pub(crate) struct Engine {
    process: Option<OwnedProcess>,
    embedded: Option<Arc<vidgrab_engine::RustEngine>>,
    token: String,
    port: u16,
    pub generation: u8,
    pub state: &'static str,
    next_restart: Option<Instant>,
    components: Value,
    protocol_range: Option<(u16, u16)>,
    active_version: String,
    active_unverified: bool,
    auto_rolled_back: bool,
    change_listener: Option<Arc<dyn Fn(&'static str) + Send + Sync>>,
}

impl Engine {
    pub fn new() -> Self {
        Self {
            process: None,
            embedded: None,
            token: String::new(),
            port: 0,
            generation: 0,
            state: "starting",
            next_restart: Some(Instant::now()),
            components: Value::Null,
            protocol_range: None,
            active_version: updates::APP_VERSION.to_owned(),
            active_unverified: false,
            auto_rolled_back: false,
            change_listener: None,
        }
    }

    pub fn set_change_listener(&mut self, listener: Arc<dyn Fn(&'static str) + Send + Sync>) {
        if let Some(ref rust_engine) = self.embedded {
            rust_engine.set_change_listener(Some(Arc::clone(&listener)));
        }
        self.change_listener = Some(listener);
    }

    pub fn is_embedded(&self) -> bool {
        self.embedded.is_some()
    }

    fn emit_change(&self, topic: &'static str) {
        if let Some(ref listener) = self.change_listener {
            listener(topic);
        }
    }

    pub fn stop_cleanly(&mut self) {
        if let Some(rust_engine) = self.embedded.take() {
            rust_engine.shutdown();
        }
        self.process.take();
        self.port = 0;
        self.next_restart = None;
        self.protocol_range = None;
        self.auto_rolled_back = false;
        self.state = "starting";
    }

    fn wants_embedded_rust(config: &Config) -> bool {
        if let Ok(mode) = std::env::var("VIDGRAB_ENGINE_MODE") {
            if mode.eq_ignore_ascii_case("rust") || mode.eq_ignore_ascii_case("embedded") {
                return true;
            }
            if mode.eq_ignore_ascii_case("external") {
                return false;
            }
        }
        config.engine.as_os_str() == "builtin"
            || config.engine.file_name().and_then(|n| n.to_str()) == Some("vidgrab-rust-builtin")
    }

    fn launch(&mut self, config: &Config) -> io::Result<()> {
        if Self::wants_embedded_rust(config) {
            self.active_version = env!("CARGO_PKG_VERSION").to_owned();
            self.active_unverified = false;
            self.auto_rolled_back = false;
            self.generation += 1;
            self.state = "starting";
            let mut extra_tool_dirs = vec![config.data_dir.join("tools")];
            if let Some(parent) = config.app.parent() {
                extra_tool_dirs.push(parent.to_path_buf());
                extra_tool_dirs.push(parent.join("tools"));
            }
            if let Some(parent) = config.engine.parent() {
                extra_tool_dirs.push(parent.join("_internal/tools"));
                extra_tool_dirs.push(parent.to_path_buf());
            }
            let engine = vidgrab_engine::RustEngine::start(vidgrab_engine::EngineConfig {
                data_dir: config.data_dir.clone(),
                download_dir: config.download_dir.clone(),
                extra_tool_dirs,
            })
            .map_err(io::Error::other)?;
            if let Some(ref listener) = self.change_listener {
                engine.set_change_listener(Some(Arc::clone(listener)));
            }
            self.components = engine.components_json();
            self.protocol_range = Some((1, 1));
            self.embedded = Some(Arc::new(engine));
            self.process = None;
            self.next_restart = None;
            self.state = "ready";
            self.emit_change("status");
            return Ok(());
        }

        let target = updates::resolve_engine_target(&config.data_dir, &config.engine);
        self.active_version = target.version.clone();
        self.active_unverified = target.unverified;
        self.auto_rolled_back = false;
        self.generation += 1;
        self.state = "starting";

        let attempt = (|| -> io::Result<()> {
            let mut random = [0_u8; 32];
            getrandom::fill(&mut random).map_err(io::Error::other)?;
            self.token = random.iter().map(|byte| format!("{byte:02x}")).collect();
            let logs = config.data_dir.join("logs");
            std::fs::create_dir_all(&logs)?;
            let log = OpenOptions::new().create(true).append(true).open(logs.join("engine.log"))?;
            let mut owned = OwnedProcess::spawn(&target.path, &[], log)?;
            let bootstrap = json!({"token": self.token, "data_dir": config.data_dir, "download_dir": config.download_dir});
            let mut input = owned.take_input();
            writeln!(input, "{bootstrap}")?;
            drop(input);
            let output = owned.take_output();
            let (sender, receiver) = mpsc::sync_channel(1);
            let reader = std::thread::spawn(move || {
                let mut line = Vec::new();
                let result = BufReader::new(output).take(4097).read_until(b'\n', &mut line).map(|_| line);
                let _ = sender.send(result);
            });
            let line = receiver.recv_timeout(Duration::from_secs(12))
                .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "Engine readiness deadline exceeded"))??;
            let _ = reader.join();
            let ready: Ready = serde_json::from_slice(&line).map_err(io::Error::other)?;
            if line.len() > 4096 || ready.spike_version != 1 || ready.pid != owned.id() || ready.port == 0 {
                return Err(io::Error::other("Invalid engine readiness message"));
            }
            transport::engine_request(ready.port, &self.token, "GET", "/health", None)?;
            // Preserve legacy readiness framing. An old engine remains usable for
            // lifecycle fixtures, but cannot receive versioned control mutations.
            self.protocol_range = transport::engine_request(ready.port, &self.token, "POST", "/v1/requests",
                Some(json!({"protocol_version":1,"request_id":"engine-negotiation","operation":"capabilities.get","params":{}})))
                .ok().filter(|reply| reply["ok"] == true).and_then(|reply| {
                    let minimum = u16::try_from(reply["data"]["protocol_min"].as_u64()?).ok()?;
                    let maximum = u16::try_from(reply["data"]["protocol_max"].as_u64()?).ok()?;
                    (minimum > 0 && minimum <= maximum).then_some((minimum, maximum))
                });
            if target.unverified && !self.supports_protocol(updates::SUPPORTED_PROTOCOL_VERSION) {
                return Err(io::Error::other("Updated engine failed protocol v1 capabilities check"));
            }
            self.port = ready.port;
            self.components = ready.components;
            self.process = Some(owned);
            self.next_restart = None;
            self.state = "ready";
            if target.unverified {
                updates::mark_active_verified(&config.data_dir);
                self.active_unverified = false;
            }
            self.emit_change("status");
            Ok(())
        })();

        if let Err(err) = attempt {
            self.process.take();
            if target.unverified {
                let _ = updates::rollback_failed_activation(&config.data_dir, &err.to_string());
                self.active_unverified = false;
                self.auto_rolled_back = true;
            }
            return Err(err);
        }
        Ok(())
    }

    fn schedule_restart(&mut self, config: &Config) {
        self.process.take();
        if self.auto_rolled_back {
            self.auto_rolled_back = false;
            self.generation = 0;
            self.state = "recovering";
            self.next_restart = Some(Instant::now());
            return;
        }
        if self.active_unverified || updates::load_update_state(&config.data_dir).unverified_activation {
            let _ = updates::rollback_failed_activation(&config.data_dir, "Updated engine exited before stabilizing");
            self.active_unverified = false;
            self.generation = 0;
            self.state = "recovering";
            self.next_restart = Some(Instant::now());
            return;
        }
        if self.generation >= 4 {
            self.state = "failed";
            self.next_restart = None;
        } else {
            self.state = "recovering";
            self.next_restart = Some(Instant::now() + Duration::from_millis(250 * (1 << self.generation.saturating_sub(1))));
        }
        self.emit_change("status");
    }

    pub fn restart_now(&mut self, config: &Config) -> io::Result<()> {
        self.stop_cleanly();
        self.generation = 0;
        if let Err(error) = self.launch(config) {
            self.schedule_restart(config);
            // If launch auto-rolled back to a previous known-good bundle, restart immediately on it.
            if self.next_restart.is_some_and(|deadline| Instant::now() >= deadline) && self.generation == 0 {
                if self.launch(config).is_err() {
                    self.schedule_restart(config);
                }
            }
            return Err(error);
        }
        Ok(())
    }

    pub fn tick(&mut self, config: &Config) {
        if self.process.as_mut().is_some_and(|process| !matches!(process.has_exited(), Ok(false))) {
            self.schedule_restart(config);
        }
        if self.next_restart.is_some_and(|deadline| Instant::now() >= deadline) {
            if let Err(error) = self.launch(config) {
                eprintln!("Engine start failed: {error}");
                self.schedule_restart(config);
            }
        }
    }

    pub fn snapshot(&self, data_dir: &std::path::Path) -> Value {
        let upd = updates::load_update_state(data_dir);
        json!({
            "state": self.state,
            "engine_mode": if self.embedded.is_some() { "rust-embedded" } else { "external" },
            "supervisor_pid": std::process::id(),
            "engine_pid": if self.embedded.is_some() { Some(std::process::id()) } else { self.process.as_ref().map(|process| process.id()) },
            "engine_generation": self.generation,
            "components": self.components,
            "protocol_min": self.protocol_range.map(|range| range.0),
            "protocol_max": self.protocol_range.map(|range| range.1),
            "app_version": updates::APP_VERSION,
            "engine_bundle_version": self.active_version,
            "rollback_notice": upd.rollback_notice,
        })
    }

    pub fn supports_protocol(&self, version: u16) -> bool {
        self.protocol_range.is_some_and(|(minimum, maximum)| (minimum..=maximum).contains(&version))
    }

    pub fn client(&self, data_dir: &std::path::Path) -> Option<EngineClient> {
        if self.state != "ready" {
            return None;
        }
        let base_snapshot = self.snapshot(data_dir);
        if let Some(ref rust_engine) = self.embedded {
            Some(EngineClient {
                backend: EngineBackend::Embedded(Arc::clone(rust_engine)),
                base_snapshot,
                is_embedded: true,
            })
        } else {
            Some(EngineClient {
                backend: EngineBackend::External {
                    port: self.port,
                    token: self.token.clone(),
                },
                base_snapshot,
                is_embedded: false,
            })
        }
    }

    pub fn request(&self, operation: &str, params: &serde_json::Map<String, Value>, data_dir: &std::path::Path) -> io::Result<Value> {
        let Some(client) = self.client(data_dir) else {
            return Err(io::Error::other("Engine is not ready"));
        };
        client.request(operation, params)
    }
}
