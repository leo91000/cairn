#[cfg(unix)]
use axum::{extract::Request, middleware::Next, response::IntoResponse};
use cairn_installation::{
    config::Config,
    error::{Error, Result},
    service::Service,
    validation::text,
};
use serde_json::{Value, json};
#[cfg(unix)]
use std::future::IntoFuture;
use std::{io::IsTerminal, path::Path, process::ExitCode, sync::Arc, time::Duration};
use tokio::io::AsyncWriteExt;
use tokio_util::sync::CancellationToken;
use tracing::Instrument;

mod cli_help;
#[cfg(unix)]
mod linux_commands;

fn main() -> ExitCode {
    main_with_router(cairn_installation::http::router)
}

/// The worker test example supplies a synthetic relay transport; the shipped binary always uses
/// the installation router. This is an in-process seam, never an environment flag.
pub fn main_with_router<F, Fut>(router: F) -> ExitCode
where
    F: FnOnce(Arc<Service>) -> Fut,
    Fut: std::future::Future<Output = Result<axum::Router>>,
{
    let args = match cli_help::normalize(std::env::args().skip(1).collect()) {
        Ok(args) => args,
        Err(error) => {
            eprintln!("{}", error.message);
            return ExitCode::FAILURE;
        }
    };
    match cli_help::render(&args) {
        Ok(Some(help)) => {
            print!("{help}");
            return ExitCode::SUCCESS;
        }
        Ok(None) => {}
        Err(error) => {
            eprintln!("{}", error.message);
            return ExitCode::FAILURE;
        }
    }

    #[cfg(unix)]
    if let Some(result) = linux_commands::before_runtime(&args) {
        return match result {
            Ok(()) => ExitCode::SUCCESS,
            Err(message) => {
                eprintln!("{message}");
                ExitCode::FAILURE
            }
        };
    }

    if args.first().is_some_and(|arg| arg == "plugin-worker") {
        return match cairn_plugin_runtime::worker() {
            Ok(()) => ExitCode::SUCCESS,
            Err(_) => ExitCode::FAILURE,
        };
    }
    if args.first().is_some_and(|arg| arg == "mcp-code-worker") {
        return match cairn_installation::mcp_server::code_mode::worker() {
            Ok(()) => ExitCode::SUCCESS,
            Err(_) => ExitCode::FAILURE,
        };
    }
    if args.first().is_some_and(|arg| arg == "browser-mcp") {
        let check = args.iter().skip(1).any(|arg| arg == "--check");
        return exit_code(cairn_installation::browser_profiles::run_mcp_command(check));
    }
    // Antigravity refuses the tool unless this prints an allow decision.
    if args.first().is_some_and(|arg| arg == "antigravity-hook") {
        return match cairn_installation::antigravity::hook::main(&args[1..]) {
            Ok(_) => ExitCode::SUCCESS,
            Err(_) => ExitCode::FAILURE,
        };
    }
    cairn_installation::tls::install_provider();

    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "warn,cairn_performance=info".into()),
        )
        .with_writer(std::io::stderr)
        // Agent stderr becomes run diagnostics; styling only helps in a terminal.
        .with_ansi(std::io::stderr().is_terminal())
        .init();
    #[cfg(windows)]
    if args.first().is_some_and(|arg| arg == "node-service") {
        return match cairn_installation::native::host_service(&args[1..]) {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("{}", error.message);
                ExitCode::FAILURE
            }
        };
    }
    let threads = std::env::var("CAIRN_HTTP_THREADS")
        .ok()
        .and_then(|n| n.parse::<usize>().ok())
        .filter(|n| *n > 0 && *n <= 32)
        .unwrap_or(2);
    let native_controller = args.first().is_some_and(|arg| arg == "native-controller");
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(threads)
        .enable_all()
        .build()
        .expect("Tokio runtime");
    let result = runtime.block_on(entry(args, router));
    if native_controller || cfg!(windows) {
        // Run-local owners live on retained native workers. A blocked host
        // metadata read must not make node shutdown join an unkillable thread.
        // On Windows, neither can a thread that waits for console input.
        runtime.shutdown_timeout(Duration::from_secs(2));
    }
    exit_code(result)
}

fn exit_code(result: Result<i32>) -> ExitCode {
    match result {
        Ok(code) => ExitCode::from(code.clamp(0, 255) as u8),
        Err(error) => {
            eprintln!("{}", error.message);
            ExitCode::FAILURE
        }
    }
}

async fn shutdown(stop: CancellationToken) {
    cairn_installation::process::stop_requested().await;
    stop.cancel();
}

fn arg<'a>(args: &'a [String], index: usize, missing: &str) -> Result<&'a String> {
    args.get(index).ok_or_else(|| Error::bad(missing))
}

async fn entry<F, Fut>(args: Vec<String>, router: F) -> Result<i32>
where
    F: FnOnce(Arc<Service>) -> Fut,
    Fut: std::future::Future<Output = Result<axum::Router>>,
{
    // Only a manager serves the installation, and it runs on Linux.
    #[cfg(windows)]
    drop(router);

    let mode = args.first().map_or("serve", String::as_str);
    if ["--version", "-V", "version"].contains(&mode) {
        println!("cairn {}", env!("CARGO_PKG_VERSION"));
        return Ok(0);
    }
    #[cfg(unix)]
    if mode == "supervise" {
        return cairn_installation::supervisor::entry(
            arg(&args, 1, "Missing supervised executable.")?,
            &args[2..],
        )
        .await;
    }
    let stop = CancellationToken::new();
    tokio::spawn(shutdown(stop.clone()));
    #[cfg(unix)]
    if let Some(result) = linux_commands::run(&args, stop.clone()).await {
        return result;
    }
    match mode {
        "rotate-token" => {
            let config = Config::load()?;
            cairn_installation::relay::rotate_token(&config.data_dir.join("installation-relay"))
                .await?;
            println!(
                "Installation credential rotated. Restart the manager to load its new identity."
            );
        }
        "claim" => {
            let config = Config::load()?;
            let beacon = std::env::var("CAIRN_BEACON_ORIGIN").ok();
            let name = std::env::var("CAIRN_INSTALLATION_NAME")
                .unwrap_or_else(|_| "My installation".into());
            cairn_installation::relay::device_claim(
                beacon.as_deref(),
                &config.data_dir.join("installation-relay"),
                &name,
                stop,
                |url, code, name, fingerprint| {
                    println!("Open {url} and review this device claim code: {code}");
                    println!("Installation: {name}");
                    println!("Installation fingerprint: {fingerprint}");
                    println!("Compare this fingerprint in the app before confirming the claim.");
                    let _ = std::io::Write::flush(&mut std::io::stdout());
                },
            )
            .await?;
            println!("Installation claimed. Restart the manager to load its new identity.");
        }
        "node-enroll" => {
            cairn_installation::nodes::connector::enroll(
                arg(&args, 1, "Missing master HTTPS origin.")?,
                Path::new(arg(&args, 2, "Missing private node directory.")?),
            )
            .await?;
        }
        "node-daemon" => {
            let directory = arg(&args, 1, "Missing node identity directory.")?;
            #[cfg(windows)]
            cairn_installation::native::follow_supervisor(&stop);
            cairn_installation::nodes::daemon(Path::new(directory), stop).await?;
        }
        "node-connect" => {
            let directory = arg(&args, 1, "Missing private node directory.")?;
            cairn_installation::nodes::connector::connect(Path::new(directory), stop).await?;
        }
        "native-controller" => cairn_installation::native::serve(stop).await?,
        "toolkit-env" => {
            let config = Config::load()?;
            let environment =
                cairn_installation::toolkit::environment(&config.home, std::env::vars().collect())
                    .await?;
            println!("{}", serde_json::to_string(&environment)?);
        }
        "mcp-stdio-allowlist" => {
            return cairn_installation::rpc::serve_filtered_mcp(
                Path::new(arg(&args, 1, "Missing MCP tool selection.")?),
                arg(&args, 2, "Missing MCP executable.")?,
                &args[3..],
                stop,
            )
            .await;
        }
        "runner-client" => {
            let runner = arg(&args, 1, "Missing runner identifier.")?;
            return cairn_installation::runner::client(runner, stop).await;
        }
        "chat" => return chat_command(args.get(1), stop).await,
        "plugin" => cairn_installation::plugins::cli::run(&args[1..]).await?,
        "codex-service" => {
            let config = Config::load()?;
            let home =
                std::env::var("CODEX_HOME").map_err(|_| Error::bad("Missing Codex home."))?;
            let socket = arg(&args, 1, "Missing Codex service socket.")?;
            cairn_installation::chat_process::resident::serve_with_ready(
                &config,
                Path::new(&home),
                Path::new(socket),
                stop,
                || {
                    let mut stdout = std::io::stdout().lock();
                    std::io::Write::write_all(&mut stdout, b"{\"ready\":true}\n")?;
                    std::io::Write::flush(&mut stdout)?;
                    Ok(())
                },
            )
            .await?;
        }
        "environment-entry" => return environment_entry(stop).await,
        #[cfg(windows)]
        "serve" => {
            return Err(Error::bad(
                "The installation manager needs Linux. Windows computers run as execution nodes.",
            ));
        }
        #[cfg(unix)]
        "serve" => serve(stop, router).await?,
        _ => {
            return Err(Error::bad(
                "Unknown command. Run 'cairn --help' for available commands.",
            ));
        }
    }
    Ok(0)
}

async fn read_stdin_json() -> Result<Value> {
    let bytes = cairn_installation::process::read_bounded(tokio::io::stdin(), 8_000_000).await?;
    Ok(serde_json::from_slice(&bytes)?)
}

async fn chat_command(binary: Option<&String>, stop: CancellationToken) -> Result<i32> {
    let plan = read_stdin_json().await?;
    let mut config = Config::load()?;
    let provider = cairn_installation::provider::Provider::of_agent(&plan)?;
    if let Some(binary) = binary {
        provider.adapter().set_binary(&mut config, binary.clone());
    }
    chat(&config, plan, stop).await
}

async fn environment_entry(stop: CancellationToken) -> Result<i32> {
    #[cfg(unix)]
    let (stream, plan) = linux_commands::connect_environment().await?;
    #[cfg(windows)]
    let (stream, plan) = cairn_installation::native::connect_environment().await?;
    #[cfg(unix)]
    let _docker_activation = if cairn_installation::native::administrator(&plan) {
        Some(cairn_installation::native::docker::administrator::activate_on_request()?)
    } else {
        None
    };
    let launch = provider_launch(&plan, false).await?;
    let remaining = plan["expires"].as_i64().map_or(86_400_000, |expiry| {
        expiry
            .saturating_sub(cairn_installation::config::now())
            .clamp(0, 86_400_000)
    }) as u64;
    let deadline = cairn_installation::background_jobs::boot_ms()?.saturating_add(remaining);
    let mut job_environment = launch.environment;
    // A background job does not inherit the provider turn's MCP or account
    // broker. Workspace credentials remain under their normal grant policy.
    for key in [
        "CAIRN_MCP_RUN_TOKEN",
        "CAIRN_MCP_ORIGIN",
        "CAIRN_AUTH_SOCKET",
        "CAIRN_CODEX_SERVICE",
    ] {
        job_environment.remove(key);
    }
    let jobs = cairn_installation::background_jobs::Registry::new(
        &std::env::current_exe()?,
        &launch.cwd,
        job_environment,
        deadline,
    );
    cairn_installation::background_jobs::environment::serve(stream, plan, jobs, stop, |plan| {
        let plan = plan.clone();
        Box::pin(async move { provider_launch(&plan, true).await })
    })
    .await?;
    Ok(0)
}

fn add_resource_instructions(prompt: &mut Value, cache: &Value, launcher: &Path) {
    if cache["client"] == "administrator" && cache["pool"].is_object() && launcher.is_file() {
        let instructions = text(prompt, "instructions");
        prompt["instructions"] = format!(
            "{instructions}\n\nFor temporary foreground VMs, emulators or servers you start, use cairn-resource run --memory-mib N -- SERVICE ARGS ::: TEST ARGS. Budget peak MiB including overhead. Have TEST wait for readiness and stay running until all work finishes. For manual use run cairn-resource run --interactive --memory-mib N -- SERVICE ARGS and keep stdin open. Reply keep or stop to its prompts. Never daemonize, attach existing processes or use this for persistent services."
        ).into();
    }
}

async fn provider_launch(
    plan: &Value,
    environment_ready: bool,
) -> Result<cairn_installation::background_jobs::environment::Launch> {
    let prepared = std::time::Instant::now();
    let started_at_ms = cairn_installation::performance::unix_ms();
    let run_id = cairn_installation::performance::identity(text(plan, "runId"));
    let attempt_id = cairn_installation::performance::identity(text(plan, "id"));
    let home = cairn_installation::process::workload_home()?;
    let inherited = std::env::vars().collect();
    let resumes_firecracker_session =
        plan["backend"] == "firecracker" && !text(&plan["chat"], "sessionId").is_empty();
    let mut env = if resumes_firecracker_session {
        cairn_installation::toolkit::environment_for_resume(&home, inherited, environment_ready)
            .await?
    } else {
        cairn_installation::toolkit::environment(&home, inherited).await?
    };
    tracing::info!(target: "cairn_performance", operation = "runner_entry", run_id, attempt_id,
        phase = "toolkit", started_at_ms, elapsed_ms = prepared.elapsed().as_millis() as u64);
    for key in ["CAIRN_MCP_RUN_TOKEN", "CAIRN_MCP_ORIGIN"] {
        if let Some(value) = plan["mcpEnv"][key].as_str() {
            env.insert(key.into(), value.into());
        }
    }
    let cwd = Path::new(text(plan, "cwd"));

    // Launch a Rust chat process with its complete private environment;
    // changing global process environment after Tokio starts is unsafe.
    let binary = std::env::current_exe()?;
    let provider = cairn_installation::provider::Provider::of_agent(&plan["chat"])?;
    let adapter = provider.adapter();
    let state_home = home.join(adapter.state_directory());
    for engine in cairn_installation::provider::Provider::ALL {
        let adapter = engine.adapter();
        adapter.isolate_environment(&mut env, &home.join(adapter.state_directory()));
    }

    adapter.configure_environment(&mut env, &state_home);
    // The chat plan carries the provider. Leave the optional executable override
    // unset so the runner uses its configured CLI (for example, Antigravity uses agy).
    let args = vec!["chat".to_owned()];
    let binary = binary
        .to_str()
        .ok_or_else(|| Error::bad("Invalid executable path."))?;
    let mut prompt = plan["chat"].clone();
    env.remove(cairn_installation::run_output::NATIVE_ATTEMPT_ENV);
    cairn_installation::build_cache::configure(plan, &mut env);
    if env.contains_key("CAIRN_BUILD_GUARD") {
        let instructions = text(&prompt, "instructions");
        prompt["instructions"] = format!(
            "{instructions}\n\nFor Rust builds, preserve the Cairn cargo launcher first on PATH and keep CAIRN_BUILD_CACHE and the default job count. Use CAIRN_CARGO_UNCACHED=1 for a single diagnostic build only. After compiling, run cargo cairn-stats and include the conversation's cache hits, downloads and estimated compiler work avoided in your summary."
        ).into();
    }
    if env.contains_key("CAIRN_BUILD_CACHE") {
        add_resource_instructions(
            &mut prompt,
            &plan["buildCache"],
            Path::new("/opt/cairn-mbx/bin/cairn-resource"),
        );
    }
    if provider == cairn_installation::provider::Provider::Acp && plan["backend"] == "firecracker" {
        prompt["backend"] = "firecracker".into();
    }
    if plan["backend"] == "native" {
        prompt["backend"] = "native".into();
        if let Some(jobs) = plan["nativeBuildJobs"].as_u64() {
            env.insert("CARGO_BUILD_JOBS".into(), jobs.to_string());
            env.insert(
                "GRADLE_OPTS".into(),
                format!("-Dorg.gradle.workers.max={jobs}"),
            );
        }
        env.insert(
            cairn_installation::run_output::NATIVE_ATTEMPT_ENV.into(),
            text(plan, "id").into(),
        );
    }
    Ok(cairn_installation::background_jobs::environment::Launch {
        program: binary.into(),
        args,
        cwd: cwd.to_owned(),
        environment: env,
        prompt: prompt.to_string(),
    })
}

#[cfg(unix)]
fn spawn_account_polling(service: &Arc<Service>) -> tokio::task::JoinHandle<()> {
    let s = service.clone();
    tokio::spawn(async move {
        let mut timer = tokio::time::interval(Duration::from_secs(15));
        timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                () = s.shutdown.cancelled() => break,
                _ = timer.tick() => {
                    let result = s.accounts.poll(&s, true).await;
                    if let Err(error) = result {
                        tracing::warn!(operation = "accounts", error = %error, "Background operation failed");
                    }
                }
            }
        }
    })
}

#[cfg(unix)]
fn restart_receipt_transport(path: &str) -> bool {
    matches!(path, "/internal/nodes/poll" | "/internal/nodes/reply")
        || (path.starts_with("/internal/execution/") && path.ends_with("/disk-receipts"))
}

#[cfg(unix)]
/// The node still fetches the runtime seed and plan for a retained
/// admission already in flight, and can report its final result. Each
/// callback keeps the ordinary node and attempt authorization.
fn drain_transport(path: &str) -> bool {
    restart_receipt_transport(path)
        || path == "/internal/nodes/heartbeat"
        || path.starts_with("/internal/execution/")
        || path
            .strip_prefix("/internal/node-workspace/")
            .and_then(|path| path.split_once('/'))
            .is_some_and(|(attempt, operation)| {
                !attempt.is_empty()
                    && matches!(
                        operation,
                        "lease" | "plan" | "seed" | "archive" | "inbox" | "auth" | "result"
                    )
            })
}

#[cfg(unix)]
async fn serve<F, Fut>(stop: CancellationToken, make_router: F) -> Result<()>
where
    F: FnOnce(Arc<Service>) -> Fut,
    Fut: std::future::Future<Output = Result<axum::Router>>,
{
    let config = Config::load()?;
    cairn_installation::toolkit::environment(&config.home, std::env::vars().collect()).await?;
    std::fs::create_dir_all(&config.data_dir)?;
    let _manager_lock = cairn_installation::file_lock::exclusive(
        &config.data_dir.join("manager.lock"),
        "Another manager owns this installation. Stop it before starting this manager.",
    )?;
    let service = tokio::select! {
        () = stop.cancelled() => return Ok(()),
        service = Service::new(config) => service?,
    };
    let listener =
        tokio::net::TcpListener::bind((service.config.host.as_str(), service.config.port)).await?;
    let ready = CancellationToken::new();
    let router_ready = ready.clone();
    let draining = service.shutdown.clone();
    let router = make_router(service.clone())
        .await?
        .layer(axum::middleware::from_fn(
            move |request: Request, next: Next| {
                let ready = router_ready.clone();
                let closing = draining.is_cancelled();
                async move {
                    let path = request.uri().path();
                    if closing && !drain_transport(path) {
                        return Error::unavailable("Cairn is restarting.").into_response();
                    }
                    if ready.is_cancelled() || restart_receipt_transport(request.uri().path()) {
                        next.run(request).await
                    } else {
                        Error::unavailable("Cairn is restoring pending work.").into_response()
                    }
                }
            },
        ));
    let mut background = Vec::new();
    let relay_directory = service.config.data_dir.join("installation-relay");
    let identity_exists = tokio::fs::try_exists(relay_directory.join("identity.json")).await?;
    if !identity_exists && let Ok(code) = std::env::var("CAIRN_INSTALLATION_CLAIM_CODE") {
        let claimed = async {
            let origin = std::env::var("CAIRN_BEACON_ORIGIN")
                .map_err(|_| Error::bad("Set CAIRN_BEACON_ORIGIN to claim this installation."))?;
            let name = std::env::var("CAIRN_INSTALLATION_NAME")
                .unwrap_or_else(|_| "My installation".into());
            cairn_installation::relay::claim(&origin, &relay_directory, &code, &name).await
        }
        .await;
        if let Err(error) = claimed {
            tracing::warn!(
                error = %error,
                "Installation claim failed; continuing without a relay. Check the beacon origin and obtain a new claim code before restarting"
            );
        }
    }

    // Gateway-backed nodes carry execution traffic through the installation
    // relay. Their WebSocket and direct channels must outlive the worker drain.
    let relay_shutdown = CancellationToken::new();
    let _relay_guard = relay_shutdown.clone().drop_guard();
    if identity_exists || tokio::fs::try_exists(relay_directory.join("identity.json")).await? {
        let relay_router = router.clone();
        let relay_stop = relay_shutdown.clone();
        let relay_service = service.clone();
        background.push(tokio::spawn(async move {
            if cairn_installation::relay::connect(
                relay_directory,
                relay_router,
                relay_service,
                relay_stop,
            )
            .await
            .is_err()
            {
                tracing::error!(
                    "Installation relay could not start; check the private installation identity"
                );
            }
        }));
    }

    let address = listener.local_addr()?;
    let s = service.clone();
    let closing = async move {
        stop.cancelled().await;
        s.worker.drain_native_deliveries().await;
        s.shutdown.cancel();
        // Keep the authenticated node relay listening while workers cancel
        // their exact turns, drain their output and fence the environments.
        s.worker.close().await;
    };
    let serving = axum::serve(
        listener,
        router.into_make_service_with_connect_info::<std::net::SocketAddr>(),
    )
    .with_graceful_shutdown(closing)
    .into_future();
    tokio::pin!(serving);
    let initialization = async {
        if service.config.worker_enabled {
            // Resumed runs mask plugin token formats from their first line of output.
            cairn_installation::plugins::runtime::load_secret_patterns(&service).await;
            service.worker.keep_environments_ready()?;
            service.worker.start(service.clone()).await?;
            background.push(tokio::spawn(service.plugins.clone().start(service.clone())));
            background.push(tokio::spawn(cairn_installation::rules::engine::start(
                service.clone(),
            )));
            background.push(spawn_account_polling(&service));
        }
        ready.cancel();
        println!("Listening on http://{address}");
        Ok::<(), Error>(())
    };
    // Enrolled controllers use this server's authenticated relay to supply
    // cached job receipts before worker restart invalidates old holds.
    let stopped_during_startup = tokio::select! {
        result = initialization => { result?; false }
        result = &mut serving => { result?; true }
    };
    if !stopped_during_startup {
        serving.await?;
    }
    service.shutdown.cancel();
    service.avatars.close().await;
    service.worker.close().await;
    relay_shutdown.cancel();
    if let Err(error) = service.accounts.cancel(&service).await {
        tracing::warn!(error = %error, "Account shutdown failed");
    }
    for task in background {
        // A panicked background job has already been reported by the runtime.
        let _ = task.await;
    }
    Ok(())
}

// A native pause waits for the wrapper's receipt. Bound capture work from
// the stop signal, including time the adapter already spent winding down.
// When this expires the manager keeps its last provisional sample.
async fn finish_review(
    stop: &CancellationToken,
    stopping: Option<tokio::time::Instant>,
    mut failure: tokio::sync::watch::Receiver<Option<tokio::time::Instant>>,
    capture: impl Future<Output = ()>,
) {
    let deadline = async {
        let start = if let Some(start) = stopping {
            start
        } else {
            stop.cancelled().await;
            tokio::time::Instant::now()
        };
        tokio::time::sleep_until(start + Duration::from_millis(600)).await;
    };
    // Managed Codex waits ten seconds for a failure receipt. Count from
    // the first failure frame, even when the adapter is still winding down.
    // Leave half the window for draining stdout and closing the runner.
    let failure_deadline = async {
        let started = failure
            .wait_for(Option::is_some)
            .await
            .ok()
            .and_then(|at| *at);
        if let Some(started) = started {
            tokio::time::sleep_until(started + Duration::from_secs(5)).await;
        }
    };
    tokio::select! {
        biased;
        () = deadline => {}
        () = failure_deadline => {}
        () = capture => {}
    }
}

async fn chat(config: &Config, mut plan: Value, stop: CancellationToken) -> Result<i32> {
    let native = plan["backend"] == "native";
    let (tx, mut rx) = tokio::sync::mpsc::channel::<Value>(32);
    let (failed_at, failure_clock) = tokio::sync::watch::channel(None);
    let run_id = cairn_installation::performance::identity(text(&plan, "runId"));
    let attempt_id = cairn_installation::performance::identity(text(&plan, "attemptId"));
    let span =
        tracing::info_span!(target: "cairn_performance", "agent_attempt", run_id, attempt_id);
    let provider = cairn_installation::provider::Provider::of_agent(&plan)?;
    let mut activity =
        cairn_installation::performance::Activity::new(run_id, attempt_id, "adapter", provider);
    let startup = cairn_installation::performance::Startup::new(run_id, attempt_id, provider);
    let opened = startup.clone();
    let output = tokio::spawn(
        async move {
            let mut stdout = tokio::io::stdout();
            let mut heartbeat = cairn_installation::performance::heartbeat();
            // A turn fails once. A later failure of the same turn, such as the
            // adapter's own error after the provider reported why, repeats it.
            let mut failed = false;
            let mut reported_disk_failures = std::collections::HashSet::new();
            let mut failed_commands = std::collections::HashSet::new();
            loop {
                let mut value = tokio::select! {
                    value = rx.recv() => match value {
                        Some(value) => value,
                        None => break,
                    },
                    _ = heartbeat.tick() => {
                        activity.heartbeat("receive_agent_event");
                        continue;
                    }
                };
                let terminal = value["type"] == "turn.failed";
                let disk_failure =
                    native && cairn_installation::run_output::native_disk_failure_hint(&value);
                let new_disk_failure = disk_failure
                    && reported_disk_failures
                        .insert((terminal, text(&value["item"], "id").to_owned()));
                if new_disk_failure {
                    stdout
                        .write_all(cairn_installation::run_output::NATIVE_DISK_FAILURE_HINT)
                        .await?;
                    if terminal {
                        value["runtimeDiskFailure"] = true.into();
                    }
                } else if native
                    && !disk_failure
                    && cairn_installation::run_output::failed_command(&value)
                    && (text(&value["item"], "id").is_empty()
                        || failed_commands.insert(text(&value["item"], "id").to_owned()))
                {
                    stdout
                        .write_all(cairn_installation::run_output::NATIVE_COMMAND_FAILED)
                        .await?;
                }
                match value["type"].as_str() {
                    Some("turn.started") => {
                        failed = false;
                        failed_at.send_replace(None);
                        reported_disk_failures.clear();
                        failed_commands.clear();
                    }
                    Some("turn.failed") if failed && !new_disk_failure => continue,
                    Some("turn.failed") => {
                        if !failed {
                            failed_at.send_replace(Some(tokio::time::Instant::now()));
                        }
                        failed = true;
                    }
                    _ => {}
                }

                activity.output();
                activity.observe(&value);
                opened.event(&value);
                let bytes = cairn_installation::run_output::event_line(&value);
                cairn_installation::performance::wait("stdout_write", stdout.write_all(&bytes))
                    .await?;
            }
            // Tokio stdout can still have a blocking write in flight. The final
            // turn marker must reach the worker before this process reports success.
            cairn_installation::performance::wait("stdout_flush", stdout.flush()).await?;
            activity.finish();
            Ok::<_, std::io::Error>(())
        }
        .instrument(span.clone()),
    );
    let mut review = tokio::select! {
        biased;
        capture = cairn_installation::review::Capture::begin(&mut plan, &tx) => capture,
        () = stop.cancelled() => cairn_installation::review::Capture::default(),
    };
    let progress = async {
        loop {
            tokio::time::sleep(std::time::Duration::from_secs(30)).await;
            review.publish(&tx, "partial").await;
        }
    };
    let provider_run = startup
        .observe(
            provider
                .adapter()
                .run(config, plan, tx.clone(), stop.clone()),
        )
        .instrument(span);
    let (result, stopping) = {
        tokio::pin!(provider_run);
        tokio::select! {
            biased;
            () = stop.cancelled() => {
                let start = tokio::time::Instant::now();
                (provider_run.await, Some(start))
            }
            result = &mut provider_run => (result, None),
            () = progress => unreachable!("progress runs until the provider returns"),
        }
    };
    drop(startup);
    // A stopped adapter did not fail its turn: the worker reports why it stopped.
    if let Err(error) = &result
        && !stop.is_cancelled()
    {
        let mut failure = json!({
            "type": "turn.failed",
            "error": {
                "message": error.message
            }
        });
        if matches!(
            error.code.as_deref(),
            Some(
                cairn_installation::antigravity::CLI_UNAVAILABLE_CODE
                    | cairn_installation::antigravity::PREFLIGHT_FAILED_CODE
                    | cairn_installation::antigravity::SESSION_UNAVAILABLE_CODE
            )
        ) {
            failure["error"]["code"] = json!(error.code);
        }
        if error.code.as_deref() == Some(cairn_installation::antigravity::SESSION_UNAVAILABLE_CODE)
        {
            failure["error"]["requiresFreshInput"] = true.into();
        }
        // The output task only stops when stdout is gone; nobody would read the event.
        let _ = tx.send(failure).await;
    }
    let status = if stop.is_cancelled() {
        "interrupted"
    } else if result.is_err() {
        "failed"
    } else {
        "completed"
    };
    finish_review(&stop, stopping, failure_clock, review.publish(&tx, status)).await;
    drop(tx);
    output.await.map_err(Error::internal)??;
    if native
        && stop.is_cancelled()
        && result.as_ref().is_err_and(|error| {
            error.code.as_deref()
                == Some(cairn_installation::background_jobs::environment::ADAPTER_STOPPED)
        })
    {
        return Ok(cairn_installation::background_jobs::environment::NATIVE_TURN_PAUSED);
    }
    Ok(i32::from(result.is_err()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn native_pause_does_not_wait_for_a_slow_final_comparison() {
        let stop = CancellationToken::new();
        let (_output, failure) = tokio::sync::watch::channel(None);
        let start = tokio::time::Instant::now();
        let capture = async {
            stop.cancel();
            tokio::time::sleep(Duration::from_secs(14)).await;
            panic!("capture was allowed to delay the pause receipt");
        };
        finish_review(&stop, None, failure.clone(), capture).await;
        assert!(start.elapsed() < Duration::from_secs(1));

        // Draining a slow adapter already used the capture budget.
        tokio::time::advance(Duration::from_secs(3)).await;
        let drained = tokio::time::Instant::now();
        finish_review(&stop, Some(start), failure, std::future::pending()).await;
        assert!(drained.elapsed() < Duration::from_millis(10));
    }

    #[tokio::test(start_paused = true)]
    async fn failed_turn_bounds_the_whole_capture_from_the_first_output_failure() {
        let stop = CancellationToken::new();
        let (output, failure) = tokio::sync::watch::channel(None);
        let start = tokio::time::Instant::now();
        output.send_replace(Some(start));
        tokio::time::advance(Duration::from_secs(3)).await;
        finish_review(&stop, None, failure.clone(), std::future::pending()).await;
        assert_eq!(start.elapsed(), Duration::from_secs(5));

        // The adapter can finish before the output task reads its failure.
        output.send_replace(None);
        let started = tokio::time::Instant::now();
        finish_review(&stop, None, failure, async {
            tokio::time::sleep(Duration::from_secs(1)).await;
            output.send_replace(Some(tokio::time::Instant::now()));
            std::future::pending::<()>().await;
        })
        .await;
        assert_eq!(started.elapsed(), Duration::from_secs(6));
    }

    #[test]
    fn only_provisioned_administrator_pools_advertise_temporary_resources() {
        let directory = tempfile::tempdir().unwrap();
        let launcher = directory.path().join("cairn-resource");
        let guidance = |cache: Value| {
            let mut prompt = json!({"instructions": "original"});
            add_resource_instructions(&mut prompt, &cache, &launcher);
            text(&prompt, "instructions").to_owned()
        };
        let pool = json!({"client": "administrator", "pool": {"cpus": 4, "memoryMiB": 8192}});
        assert_eq!(guidance(pool.clone()), "original");

        std::fs::write(&launcher, "").unwrap();
        assert_eq!(guidance(json!({"client": "administrator"})), "original");
        for client in ["protected", "firecracker"] {
            assert_eq!(guidance(json!({"client": client, "pool": {}})), "original");
        }
        let instructions = guidance(pool);
        assert!(instructions.starts_with("original"));
        assert!(instructions.contains("cairn-resource run --memory-mib N"));
    }

    #[cfg(unix)]
    #[test]
    fn planned_native_drain_keeps_in_flight_workspace_callbacks() {
        for operation in ["seed", "plan", "lease", "auth", "result"] {
            let path = format!("/internal/node-workspace/attempt/{operation}");
            assert!(drain_transport(&path));
            assert!(!restart_receipt_transport(&path));
        }
        assert!(drain_transport("/internal/nodes/reply"));
        assert!(!drain_transport("/api/chats"));
        assert!(!drain_transport("/internal/node-workspace/attempt/mcp"));
    }

    #[tokio::test]
    async fn isolated_antigravity_launch_uses_the_runner_executable_configuration() {
        let launch = provider_launch(
            &json!({
                "cwd": "/workspace",
                "backend": "native",
                "nativeBuildJobs": 4,
                "chat": { "provider": "antigravity" },
            }),
            false,
        )
        .await
        .unwrap();

        // A second argument to `chat` overrides the configured executable.
        // Antigravity's provider ID differs from its executable name (`agy`).
        assert_eq!(launch.args, ["chat"]);
        assert_eq!(launch.environment["CARGO_BUILD_JOBS"], "4");
        assert_eq!(
            launch.environment["GRADLE_OPTS"],
            "-Dorg.gradle.workers.max=4"
        );
        let plan: Value = serde_json::from_str(&launch.prompt).unwrap();
        assert_eq!(plan["provider"], "antigravity");
        assert_eq!(plan["backend"], "native");
    }
}
