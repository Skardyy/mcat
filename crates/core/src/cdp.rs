use anyhow::{Context, Result};
use base64::Engine;
use base64::engine::general_purpose;
use futures::{SinkExt, StreamExt};
use serde_json::{Value, json};
use std::fs::File;
use std::net::TcpListener;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;
use tokio::net::TcpStream;
use tokio::time::timeout;
use tokio_tungstenite::tungstenite::protocol::Message;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

use crate::{fetch_manager::BrowserConfig, prompter::RUNTIME};

pub struct ChromeHeadless {
    process: Arc<Mutex<Child>>,
    port: u16,
    // held for as long as this chrome is alive
    _lock: File,
}

// the chrome renders are currently sharing, gone once the last of them drops it
static SHARED: Mutex<Weak<ChromeHeadless>> = Mutex::new(Weak::new());

const START_TIMEOUT: Duration = Duration::from_secs(10);
const SHOT_TIMEOUT: Duration = Duration::from_secs(30);

fn find_available_port() -> Result<u16> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let port = listener.local_addr()?.port();
    drop(listener);
    Ok(port)
}

impl ChromeHeadless {
    /// the running chrome, or a new one if no render is using one
    pub fn shared() -> Result<Arc<Self>> {
        let mut shared = SHARED.lock().unwrap();
        if let Some(chrome) = shared.upgrade() {
            return Ok(chrome);
        }

        // a second chrome on the same profile never starts, so other mcat processes wait here
        let lock = File::create(std::env::temp_dir().join("mcat-chrome.lock"))?;
        lock.lock()?;

        let chrome = Arc::new(RUNTIME.block_on(Self::new(lock))?);
        tracing::info!("started headless chrome");
        *shared = Arc::downgrade(&chrome);
        Ok(chrome)
    }

    async fn new(lock: File) -> Result<Self> {
        let browser_config = BrowserConfig::default().context("chromium isn't installed. either install it manually (chrome/msedge will do so too) or call `mcat --fetch-chromium`")?;
        let path = browser_config.path;
        let port = find_available_port()?;
        let process = Command::new(path)
            .args([
                "--headless=new",
                &format!("--remote-debugging-port={}", port),
                &format!(
                    "--user-data-dir={}",
                    std::env::temp_dir().join("mcat-chrome-profile").display()
                ),
                "--hide-scrollbars",
                "--force-color-profile=srgb",
                "--disable-dev-shm-usage",
                "--disable-extensions",
                "--disable-plugins",
                "--disable-default-apps",
                "--disable-sync",
                "--disable-background-networking",
                "--disable-breakpad",
                "--disable-hang-monitor",
                "--block-new-web-contents",
                "--disable-notifications",
                "--run-all-compositor-stages-before-draw",
                "--disable-threaded-animation",
                "--disable-threaded-scrolling",
                "--disable-checker-imaging",
                "--disable-features=PaintHolding",
                "--disable-features=LazyFrameLoading",
                "--disable-features=ScriptStreaming",
                "--disable-features=AutofillServerCommunication",
                "--disable-features=OptimizationHints",
                "--disable-features=CertificateTransparencyComponentUpdater",
                "--disable-features=Translate",
                "--disable-features=MediaRouter",
                "--disable-features=DialMediaRouteProvider",
                "--disable-features=IsolateOrigins",
                "--disable-client-side-phishing-detection",
                "--disable-component-update",
                "--disable-component-extensions-with-background-pages",
                "--no-default-browser-check",
                "--mute-audio",
                "--password-store=basic",
                "--use-mock-keychain",
                "--no-service-autorun",
                "--deny-permission-prompts",
                "--disable-external-intent-requests",
                "--autoplay-policy=no-user-gesture-required",
                "--noerrdialogs",
                "--no-pings",
                "--disable-domain-reliability",
                "--no-first-run",
                "--disable-prompt-on-repost",
                "--disable-background-timer-throttling",
                "--disable-renderer-backgrounding",
                "--disable-backgrounding-occluded-windows",
                "--disable-ipc-flooding-protection",
                "about:blank",
            ])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;

        // make sure the process is always killed 100% (windows suck)
        let shutdown = rasteroid::term_misc::setup_signal_handler();
        let pc_arc = Arc::new(Mutex::new(process));
        let watched = Arc::downgrade(&pc_arc);
        tokio::spawn(async move {
            // ends with its chrome, an older one must not exit before the current one is killed
            while let Some(process) = watched.upgrade() {
                if shutdown.load(Ordering::SeqCst) {
                    let mut process = process.lock().unwrap();
                    let _ = process.kill();
                    std::process::exit(1);
                };
                tokio::time::sleep(tokio::time::Duration::from_millis(100)).await;
            }
        });

        let instance = Self {
            process: pc_arc,
            port,
            _lock: lock,
        };

        timeout(START_TIMEOUT, instance.wait_for_server())
            .await
            .context("headless chrome didn't start in time")??;
        Ok(instance)
    }

    async fn wait_for_server(&self) -> Result<()> {
        loop {
            if let Some(status) = self.process.lock().unwrap().try_wait()? {
                anyhow::bail!("headless chrome exited while starting: {status}");
            }
            match timeout(
                Duration::from_millis(2000),
                TcpStream::connect(format!("127.0.0.1:{}", self.port)),
            )
            .await
            {
                Ok(Ok(_)) => return Ok(()),
                Ok(Err(_)) | Err(_) => tokio::task::yield_now().await,
            }
        }
    }

    /// renders the page in a tab of its own, so renders can run together
    pub async fn capture_screenshot(&self, url: &str) -> Result<Vec<u8>> {
        let (tab, endpoint) = timeout(START_TIMEOUT, self.open_tab()).await??;
        let shot = timeout(SHOT_TIMEOUT, self.capture_tab(&endpoint, url))
            .await
            .context("headless chrome timed out taking a screenshot");
        let close = format!("http://127.0.0.1:{}/json/close/{tab}", self.port);
        let _ = timeout(START_TIMEOUT, reqwest::get(close)).await;
        shot?
    }

    async fn capture_tab(&self, endpoint: &str, url: &str) -> Result<Vec<u8>> {
        let (mut ws_stream, _) = tokio_tungstenite::connect_async(endpoint).await?;

        // Get the page ready
        self.send_command(&mut ws_stream, 1, "Page.enable", None, true)
            .await?;

        // not waiting for the reply
        self.send_command(
            &mut ws_stream,
            5,
            "Page.navigate",
            Some(json!({ "url": url })),
            false,
        )
        .await?;
        self.wait_for_load_event(&mut ws_stream).await?;

        //  Get layout metrics
        let metrics = self
            .send_command(&mut ws_stream, 2, "Page.getLayoutMetrics", None, true)
            .await?;
        let width = metrics["contentSize"]["width"].as_f64().unwrap();
        let height = metrics["contentSize"]["height"].as_f64().unwrap();
        let desired_width = 1920.0;
        let desired_height = 1080.0;
        let scalex = if width > desired_width {
            1.0
        } else {
            desired_width / width
        };
        let scaleh = if height > desired_height {
            1.0
        } else {
            desired_height / height
        };
        let scale = scalex.min(scaleh).round() as u16;

        // Set viewport
        self.send_command(
            &mut ws_stream,
            3,
            "Emulation.setDeviceMetricsOverride",
            Some(json!({
                "mobile": false,
                "width": width,
                "height": height,
                "deviceScaleFactor": scale
            })),
            false,
        )
        .await?;

        // Remove background
        self.send_command(
            &mut ws_stream,
            6,
            "Emulation.setDefaultBackgroundColorOverride",
            Some(json!({ "color": { "r": 0, "g": 0, "b": 0, "a": 0 } })),
            false,
        )
        .await?;

        // Capture screenshot
        let response = self
            .send_command(
                &mut ws_stream,
                4,
                "Page.captureScreenshot",
                Some(json!({ "format": "png", "captureBeyondViewport": true, "optimizeForSpeed": true })),
                true,
            )
            .await?;

        let screenshot_data = response["data"]
            .as_str()
            .context("failed to get screenshot")?;
        let bytes = general_purpose::STANDARD.decode(screenshot_data)?;

        tracing::info!(
            size = bytes.len(),
            "captured screenshot via headless chrome"
        );
        Ok(bytes)
    }

    // the id of a new empty tab and the websocket to drive it
    async fn open_tab(&self) -> Result<(String, String)> {
        let url = format!("http://127.0.0.1:{}/json/new?about:blank", self.port);
        let body = reqwest::Client::new().put(url).send().await?.text().await?;
        let tab: Value = serde_json::from_str(&body)?;
        let id = tab["id"].as_str().context("chrome didn't open a tab")?;
        let endpoint = tab["webSocketDebuggerUrl"]
            .as_str()
            .context("failed to get websocket for headless chrome")?;
        Ok((id.to_owned(), endpoint.to_owned()))
    }

    async fn send_command(
        &self,
        ws_stream: &mut WebSocketStream<MaybeTlsStream<TcpStream>>,
        id: u64,
        method: &str,
        params: Option<Value>,
        wait: bool,
    ) -> Result<Value> {
        let command = match params {
            Some(params) => json!({ "id": id, "method": method, "params": params }),
            None => json!({ "id": id, "method": method }),
        };

        ws_stream
            .send(Message::Text(command.to_string().into()))
            .await?;

        if wait {
            while let Some(msg) = ws_stream.next().await {
                let msg = msg?;
                if let Message::Text(text) = msg {
                    let response: Value = serde_json::from_str(&text)?;
                    if response["id"] == id {
                        if let Some(error) = response.get("error") {
                            anyhow::bail!("Chrome error: {}", error);
                        }
                        return Ok(response["result"].to_owned());
                    }
                }
            }
            anyhow::bail!("WebSocket connection closed unexpectedly")
        } else {
            Ok(Value::Null)
        }
    }

    async fn wait_for_load_event(
        &self,
        ws_stream: &mut WebSocketStream<MaybeTlsStream<TcpStream>>,
    ) -> Result<()> {
        while let Some(msg) = ws_stream.next().await {
            let msg = msg?;
            if let Message::Text(text) = msg
                && let Ok(json) = serde_json::from_str::<Value>(&text)
                && json["method"] == "Page.loadEventFired"
            {
                return Ok(());
            }
        }

        anyhow::bail!("WebSocket closed before loadEventFired")
    }
}

impl Drop for ChromeHeadless {
    fn drop(&mut self) {
        let mut process = self.process.lock().unwrap();
        let _ = process.kill();
        // gone before the next one takes the profile
        let _ = process.wait();
    }
}
