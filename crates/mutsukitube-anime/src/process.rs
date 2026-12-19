use crate::errors::*;
use crate::ipc::{IpcRequest, IpcResponse, MAX_IPC_LINE_BYTES};
use serde_json::Value;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Weak};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::{Mutex, oneshot};
use tokio::time::{Duration, timeout};

const MAX_STDERR_LINE_BYTES: usize = 4096;
const HEALTHY_UPTIME_RESET: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProcessStatus {
    Cold,
    Running,
    Failed,
    ShuttingDown,
}

#[derive(Debug, Clone, Copy)]
pub struct ProcessTimeouts {
    pub startup_ms: u64,
    pub info_ms: u64,
    pub search_ms: u64,
    pub episodes_ms: u64,
    pub heights_ms: u64,
    pub stream_ms: u64,
    pub shutdown_ms: u64,
    pub max_pending: usize,
}

impl Default for ProcessTimeouts {
    fn default() -> Self {
        Self {
            startup_ms: 5_000,
            info_ms: 10_000,
            search_ms: 30_000,
            episodes_ms: 60_000,
            heights_ms: 60_000,
            stream_ms: 60_000,
            shutdown_ms: 5_000,
            max_pending: 64,
        }
    }
}

impl ProcessTimeouts {
    pub fn for_action(&self, action: &str) -> u64 {
        match action {
            "info" => self.info_ms,
            "search" => self.search_ms,
            "episodes" => self.episodes_ms,
            "heights" => self.heights_ms,
            "stream" => self.stream_ms,
            _ => self.episodes_ms,
        }
    }
}

struct ProcessState {
    child: Option<Child>,
    stdout_task: Option<tokio::task::JoinHandle<()>>,
    stderr_task: Option<tokio::task::JoinHandle<()>>,
    pending: HashMap<String, oneshot::Sender<Result<IpcResponse, AnimeError>>>,
    counter: u64,
    generation: u64,
    status: ProcessStatus,
    stderr_tail: Vec<String>,
    restarts: u32,
    last_start: Option<std::time::Instant>,
    max_restarts: u32,
}

pub struct ProviderProcess {
    pub provider_id: String,
    pub executable: PathBuf,
    pub executable_args: Vec<String>,
    pub expected_protocol: u32,
    pub timeouts: ProcessTimeouts,
    state: Arc<Mutex<ProcessState>>,
    stdin: Arc<Mutex<Option<ChildStdin>>>,
}

struct PendingGuard {
    state: Arc<Mutex<ProcessState>>,
    request_id: String,
    active: bool,
}

impl Drop for PendingGuard {
    fn drop(&mut self) {
        if !self.active {
            return;
        }
        if let Ok(mut st) = self.state.try_lock() {
            st.pending.remove(&self.request_id);
        } else {
            let state = Arc::clone(&self.state);
            let id = std::mem::take(&mut self.request_id);
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                handle.spawn(async move {
                    state.lock().await.pending.remove(&id);
                });
            }
        }
    }
}

impl Drop for ProviderProcess {
    fn drop(&mut self) {
        if let Ok(mut st) = self.state.try_lock() {
            st.status = ProcessStatus::ShuttingDown;
            if let Some(handle) = st.stdout_task.take() {
                handle.abort();
            }
            if let Some(handle) = st.stderr_task.take() {
                handle.abort();
            }
            if let Some(mut child) = st.child.take() {
                let _ = child.start_kill();
            }
            st.pending.clear();
        }
        if let Ok(mut stdin) = self.stdin.try_lock() {
            stdin.take();
        }
    }
}

impl ProviderProcess {
    pub fn new(
        provider_id: impl Into<String>,
        executable: PathBuf,
        executable_args: Vec<String>,
        expected_protocol: u32,
        timeouts: ProcessTimeouts,
    ) -> Arc<Self> {
        let state = Arc::new(Mutex::new(ProcessState {
            child: None,
            stdout_task: None,
            stderr_task: None,
            pending: HashMap::new(),
            counter: 0,
            generation: 0,
            status: ProcessStatus::Cold,
            stderr_tail: Vec::new(),
            restarts: 0,
            last_start: None,
            max_restarts: 5,
        }));
        Arc::new(Self {
            provider_id: provider_id.into(),
            executable,
            executable_args,
            expected_protocol,
            timeouts,
            state,
            stdin: Arc::new(Mutex::new(None)),
        })
    }

    pub async fn request(
        &self,
        action: &str,
        params: Value,
        deadline_ms: Option<u64>,
    ) -> Result<IpcResponse, AnimeError> {
        let rust_timeout_ms = deadline_ms
            .unwrap_or_else(|| self.timeouts.for_action(action))
            .max(100);
        let deadline = tokio::time::Instant::now() + Duration::from_millis(rust_timeout_ms);
        let timeout_err = || {
            AnimeError::new(
                CATEGORY_TIMEOUT,
                format!(
                    "provider {} timed out after {} ms",
                    self.provider_id, rust_timeout_ms
                ),
                true,
            )
        };

        let (request_id, generation, bytes, rx) = tokio::time::timeout_at(deadline, async {
            let mut state = self.state.lock().await;
            self.ensure_started(&mut state).await?;

            if state.pending.len() >= self.timeouts.max_pending {
                return Err(AnimeError::new(
                    CATEGORY_PENDING_LIMIT,
                    format!(
                        "provider {} has too many in-flight requests",
                        self.provider_id
                    ),
                    true,
                ));
            }

            state.counter += 1;
            let request_id = format!("req-{}", state.counter);
            let (tx, rx) = oneshot::channel();
            state.pending.insert(request_id.clone(), tx);

            let ipc_request =
                IpcRequest::new(request_id.clone(), action, params).with_deadline(rust_timeout_ms);

            let mut bytes = serde_json::to_vec(&ipc_request)
                .map_err(|e| AnimeError::new(CATEGORY_MALFORMED_RESPONSE, e.to_string(), false))?;
            bytes.push(b'\n');

            Ok((request_id, state.generation, bytes, rx))
        })
        .await
        .map_err(|_| timeout_err())??;

        let mut guard = PendingGuard {
            state: Arc::clone(&self.state),
            request_id: request_id.clone(),
            active: true,
        };

        // Write to stdin without holding `self.state` so stdout/stderr readers never deadlock.
        let write_result = tokio::time::timeout_at(deadline, async {
            let mut stdin_guard = self.stdin.lock().await;
            if let Some(stdin) = stdin_guard.as_mut() {
                stdin.write_all(&bytes).await.is_ok() && stdin.flush().await.is_ok()
            } else {
                false
            }
        })
        .await;

        match write_result {
            Ok(true) => {}
            Ok(false) => {
                let err = AnimeError::new(
                    CATEGORY_PROCESS_EXITED,
                    format!("failed to write to provider {}", self.provider_id),
                    true,
                );
                guard.active = false;
                self.teardown_generation(generation, err.clone()).await;
                return Err(err);
            }
            Err(_) => {
                let err = timeout_err();
                guard.active = false;
                self.teardown_generation(generation, err.clone()).await;
                return Err(err);
            }
        }

        match tokio::time::timeout_at(deadline, rx).await {
            Ok(Ok(Ok(response))) => {
                guard.active = false;
                if response.protocol_version != self.expected_protocol {
                    return Err(AnimeError::new(
                        CATEGORY_PROTOCOL_VERSION_MISMATCH,
                        format!(
                            "provider {} protocol {} does not match expected {}",
                            self.provider_id, response.protocol_version, self.expected_protocol
                        ),
                        false,
                    ));
                }
                if response.success {
                    Ok(response)
                } else if let Some(err) = response.error {
                    Err(AnimeError {
                        category: err.code,
                        message: err.message,
                        retryable: err.retryable,
                    })
                } else {
                    Err(AnimeError::new(
                        CATEGORY_UNSUPPORTED,
                        format!(
                            "provider {} returned an unsuccessful response without an error",
                            self.provider_id
                        ),
                        false,
                    ))
                }
            }
            Ok(Ok(Err(err))) => {
                guard.active = false;
                Err(err)
            }
            Ok(Err(_)) => {
                guard.active = false;
                Err(AnimeError::new(
                    CATEGORY_PROCESS_EXITED,
                    format!(
                        "provider {} closed while request was in flight",
                        self.provider_id
                    ),
                    true,
                ))
            }
            Err(_) => {
                guard.active = false;
                let err = timeout_err();
                self.teardown_generation(generation, err.clone()).await;
                Err(err)
            }
        }
    }

    async fn teardown_generation(&self, expected_gen: u64, err: AnimeError) {
        let (child, stdout_task, stderr_task, senders) = {
            let mut st = self.state.lock().await;
            if st.generation != expected_gen {
                return;
            }
            st.status = ProcessStatus::Failed;
            let child = st.child.take();
            let stdout_task = st.stdout_task.take();
            let stderr_task = st.stderr_task.take();
            let senders: Vec<_> = st.pending.drain().map(|(_, tx)| tx).collect();
            (child, stdout_task, stderr_task, senders)
        };

        {
            let mut stdin_guard = self.stdin.lock().await;
            stdin_guard.take();
        }

        if let Some(mut child) = child {
            let _ = child.kill().await;
            let _ = child.wait().await;
        }
        if let Some(handle) = stdout_task {
            handle.abort();
        }
        if let Some(handle) = stderr_task {
            handle.abort();
        }
        for tx in senders {
            let _ = tx.send(Err(err.clone()));
        }
    }

    async fn ensure_started(&self, state: &mut ProcessState) -> Result<(), AnimeError> {
        if let Some(child) = state.child.as_mut() {
            match child.try_wait() {
                Ok(Some(_)) => {
                    let exited_err = AnimeError::new(
                        CATEGORY_PROCESS_EXITED,
                        format!("provider {} exited unexpectedly", self.provider_id),
                        true,
                    );
                    state.child = None;
                    state.status = ProcessStatus::Failed;
                    self.abort_tasks(state);
                    for (_, tx) in state.pending.drain() {
                        let _ = tx.send(Err(exited_err.clone()));
                    }
                    if let Ok(mut stdin) = self.stdin.try_lock() {
                        stdin.take();
                    }
                }
                Ok(None) => {
                    if state.status == ProcessStatus::Running || state.status == ProcessStatus::Cold
                    {
                        if let Some(last) = state.last_start
                            && last.elapsed() >= HEALTHY_UPTIME_RESET
                        {
                            state.restarts = 0;
                        }
                        state.status = ProcessStatus::Running;
                        return Ok(());
                    }
                }
                Err(e) => {
                    state.child = None;
                    state.status = ProcessStatus::Failed;
                    self.abort_tasks(state);
                    let err = AnimeError::new(CATEGORY_PROCESS_EXITED, e.to_string(), true);
                    for (_, tx) in state.pending.drain() {
                        let _ = tx.send(Err(err.clone()));
                    }
                    if let Ok(mut stdin) = self.stdin.try_lock() {
                        stdin.take();
                    }
                    return Err(err);
                }
            }
        }

        let was_failed = state.status == ProcessStatus::Failed;
        if was_failed {
            if let Some(last) = state.last_start
                && last.elapsed() >= HEALTHY_UPTIME_RESET
            {
                state.restarts = 0;
            }
            if state.restarts >= state.max_restarts {
                return Err(AnimeError::new(
                    CATEGORY_PROCESS_EXITED,
                    format!("provider {} exceeded restart limit", self.provider_id),
                    false,
                ));
            }
            if let Some(last) = state.last_start
                && last.elapsed() < Duration::from_millis(250)
            {
                return Err(AnimeError::new(
                    CATEGORY_PROCESS_EXITED,
                    format!("provider {} is restarting too quickly", self.provider_id),
                    true,
                ));
            }
        }

        let mut child = Command::new(&self.executable)
            .args(&self.executable_args)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .map_err(|e| {
                AnimeError::new(
                    CATEGORY_PROCESS_SPAWN_FAILED,
                    format!("failed to spawn {}: {}", self.executable.display(), e),
                    false,
                )
            })?;

        let stdin = child.stdin.take();
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();

        if stdin.is_none() || stdout.is_none() {
            let _ = child.kill().await;
            return Err(AnimeError::new(
                CATEGORY_PROCESS_SPAWN_FAILED,
                format!("provider {} did not expose piped stdio", self.provider_id),
                false,
            ));
        }

        let stdout = stdout.unwrap();
        let stderr = stderr.unwrap();
        let stdin = stdin.unwrap();

        state.generation = state.generation.wrapping_add(1);
        let generation = state.generation;
        let weak_state = Arc::downgrade(&self.state);
        let provider_id = self.provider_id.clone();
        let stdout_handle = tokio::spawn(stdout_reader(
            weak_state.clone(),
            generation,
            stdout,
            MAX_IPC_LINE_BYTES,
            provider_id.clone(),
        ));
        let stderr_handle = tokio::spawn(stderr_reader(weak_state, stderr, provider_id));

        {
            let mut stdin_guard = self.stdin.lock().await;
            *stdin_guard = Some(stdin);
        }
        state.child = Some(child);
        state.stdout_task = Some(stdout_handle);
        state.stderr_task = Some(stderr_handle);
        state.status = ProcessStatus::Running;
        if was_failed {
            state.restarts = state.restarts.saturating_add(1);
        }
        state.last_start = Some(std::time::Instant::now());
        Ok(())
    }

    fn abort_tasks(&self, state: &mut ProcessState) {
        if let Some(handle) = state.stdout_task.take() {
            handle.abort();
        }
        if let Some(handle) = state.stderr_task.take() {
            handle.abort();
        }
    }

    pub async fn shutdown(&self) {
        let (child, stdout_task, stderr_task) = {
            let mut state = self.state.lock().await;
            state.status = ProcessStatus::ShuttingDown;
            state.generation = state.generation.wrapping_add(1);
            let child = state.child.take();
            let stdout_task = state.stdout_task.take();
            let stderr_task = state.stderr_task.take();
            state.pending.clear();
            (child, stdout_task, stderr_task)
        };

        {
            let mut stdin_guard = self.stdin.lock().await;
            stdin_guard.take();
        }

        if let Some(mut child) = child {
            let wait = timeout(
                Duration::from_millis(self.timeouts.shutdown_ms),
                child.wait(),
            )
            .await;
            if wait.is_err() {
                let _ = child.kill().await;
                let _ = child.wait().await;
            }
        }
        if let Some(handle) = stdout_task {
            handle.abort();
        }
        if let Some(handle) = stderr_task {
            handle.abort();
        }
    }

    pub fn stderr_tail(&self) -> Vec<String> {
        self.state
            .try_lock()
            .map(|s| s.stderr_tail.clone())
            .unwrap_or_default()
    }

    pub fn status(&self) -> ProcessStatus {
        self.state
            .try_lock()
            .map(|s| s.status)
            .unwrap_or(ProcessStatus::Failed)
    }
}

async fn read_bounded_line<R: tokio::io::AsyncBufRead + Unpin>(
    reader: &mut R,
    max_bytes: usize,
) -> std::io::Result<Option<Vec<u8>>> {
    let mut buf = Vec::new();
    let mut limited = reader.take((max_bytes + 1) as u64);
    let read = limited.read_until(b'\n', &mut buf).await?;
    if read == 0 {
        return Ok(None);
    }
    Ok(Some(buf))
}

async fn stdout_reader(
    state_weak: Weak<Mutex<ProcessState>>,
    generation: u64,
    stdout: tokio::process::ChildStdout,
    max_bytes: usize,
    provider_id: String,
) {
    let mut reader = BufReader::new(stdout);
    loop {
        match read_bounded_line(&mut reader, max_bytes).await {
            Ok(None) => {
                if let Some(state) = state_weak.upgrade() {
                    fail_generation(
                        &state,
                        generation,
                        AnimeError::new(
                            CATEGORY_PROCESS_EXITED,
                            format!("provider {} closed stdout", provider_id),
                            true,
                        ),
                        false,
                    )
                    .await;
                }
                break;
            }
            Ok(Some(raw)) => {
                if raw.len() > max_bytes {
                    if let Some(state) = state_weak.upgrade() {
                        fail_generation(
                            &state,
                            generation,
                            AnimeError::new(
                                CATEGORY_OVERSIZED_RESPONSE,
                                format!("provider {} sent an oversized response", provider_id),
                                false,
                            ),
                            true,
                        )
                        .await;
                    }
                    break;
                }

                let line = String::from_utf8_lossy(&raw);
                let trimmed = line.trim_end_matches(['\n', '\r']).trim();
                if trimmed.is_empty() {
                    continue;
                }

                let Some(state) = state_weak.upgrade() else {
                    break;
                };

                match serde_json::from_str::<IpcResponse>(trimmed) {
                    Ok(response) => {
                        let sender = {
                            let mut st = state.lock().await;
                            if st.generation != generation {
                                break;
                            }
                            if response.request_id.is_empty() {
                                None
                            } else {
                                st.pending.remove(&response.request_id)
                            }
                        };
                        if let Some(tx) = sender {
                            let _ = tx.send(Ok(response));
                        }
                    }
                    Err(_) => {
                        let request_id =
                            serde_json::from_str::<Value>(trimmed).ok().and_then(|v| {
                                v.get("requestId")
                                    .and_then(Value::as_str)
                                    .map(str::to_string)
                            });
                        if let Some(id) = request_id {
                            let sender = {
                                let mut st = state.lock().await;
                                if st.generation != generation {
                                    break;
                                }
                                st.pending.remove(&id)
                            };
                            if let Some(tx) = sender {
                                let _ = tx.send(Err(AnimeError::new(
                                    CATEGORY_MALFORMED_RESPONSE,
                                    format!("provider {} sent malformed JSON", provider_id),
                                    false,
                                )));
                            }
                        }
                    }
                }
            }
            Err(e) => {
                if let Some(state) = state_weak.upgrade() {
                    fail_generation(
                        &state,
                        generation,
                        AnimeError::new(
                            CATEGORY_PROCESS_EXITED,
                            format!("provider {} stdout read failed: {}", provider_id, e),
                            true,
                        ),
                        false,
                    )
                    .await;
                }
                break;
            }
        }
    }
}

async fn stderr_reader(
    state_weak: Weak<Mutex<ProcessState>>,
    stderr: tokio::process::ChildStderr,
    provider_id: String,
) {
    let mut reader = BufReader::new(stderr);
    loop {
        match read_bounded_line(&mut reader, MAX_STDERR_LINE_BYTES).await {
            Ok(None) | Err(_) => break,
            Ok(Some(mut raw)) => {
                if raw.len() > MAX_STDERR_LINE_BYTES {
                    raw.truncate(MAX_STDERR_LINE_BYTES);
                }
                let trimmed = String::from_utf8_lossy(&raw)
                    .trim_end_matches(['\n', '\r'])
                    .to_string();
                if trimmed.is_empty() {
                    continue;
                }
                let Some(state) = state_weak.upgrade() else {
                    break;
                };
                let mut st = state.lock().await;
                st.stderr_tail.push(trimmed.clone());
                if st.stderr_tail.len() > 50 {
                    let excess = st.stderr_tail.len() - 50;
                    st.stderr_tail.drain(0..excess);
                }
                drop(st);
                if debug_logging_enabled() {
                    eprintln!("[mutsukitube-anime][{}] stderr: {}", provider_id, trimmed);
                }
            }
        }
    }
}

async fn fail_generation(
    state: &Arc<Mutex<ProcessState>>,
    expected_gen: u64,
    err: AnimeError,
    kill: bool,
) {
    let (child, senders) = {
        let mut st = state.lock().await;
        if st.generation != expected_gen {
            return;
        }
        st.status = ProcessStatus::Failed;
        let child = if kill { st.child.take() } else { None };
        let senders: Vec<_> = st.pending.drain().map(|(_, tx)| tx).collect();
        (child, senders)
    };
    if let Some(mut child) = child {
        let _ = child.kill().await;
    }
    for tx in senders {
        let _ = tx.send(Err(err.clone()));
    }
}

pub fn debug_logging_enabled() -> bool {
    std::env::var("RUST_LOG")
        .map(|value| {
            let value = value.to_lowercase();
            value.contains("debug") || value.contains("trace")
        })
        .unwrap_or(false)
        || std::env::var("MUTSUKITUBE_DEBUG")
            .map(|value| value == "1" || value.eq_ignore_ascii_case("true"))
            .unwrap_or(false)
}
