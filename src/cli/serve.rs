//! `opry trunk`: run the bridge.

use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use tokio::net::TcpListener;
use tokio::sync::watch;

use super::{Env, REVISION, VERSION, tone};
use crate::config::{self, AuthMode, Config};
use crate::frontdoor::AuthPolicy;
use crate::net::{Guarded, Peer};
use crate::store::Store;
use crate::trunk::{Options, SystemClock, Timings, Trunk};
use crate::{api, encode, frontdoor, rootlink};

/// A caller that has not read for this long is let go. Streams never end by themselves, so
/// there is no other limit on a response.
const WRITE_STALL: Duration = Duration::from_secs(10);

/// Runs the bridge until it is asked to stop.
pub(super) async fn trunk(env: Env<'_>) -> Result<(), String> {
    let cfg = config::from_env(env)?;
    // HTTP clients can include server addresses in debug events. Only Opry's own events go to the log.
    use tracing_subscriber::prelude::*;
    let output = tracing_subscriber::fmt::layer().with_writer(std::io::stderr).with_ansi(false).with_target(false);
    let allowed = tracing_subscriber::filter::Targets::new().with_target("opry", cfg.log_level);
    let _ = tracing_subscriber::registry().with(output.with_filter(allowed)).try_init();
    crate::hostnames::configure(&cfg.home_dns);
    check_encoder(&cfg.ffmpeg).await?;
    #[cfg(unix)]
    crate::purchases::initialize().map_err(|_| "Could not prepare purchased file storage.".to_owned())?;
    let protection = crate::tls::prepare(&cfg.transport)?;
    let (store, mut state) = Store::open(&cfg.data_dir).map_err(|e| e.to_string())?;
    let db = Arc::new(crate::store::db::Db::open(&cfg.data_dir).map_err(|e| e.to_string())?);
    if state.tls_required && protection.is_none() {
        return Err("This household requires TLS. Restore OPRY_TRANSPORT, OPRY_TLS_CERT and OPRY_TLS_KEY.".into());
    }
    if !state.tls_required && protection.is_some() {
        db.retire_http_sessions().map_err(|e| e.to_string())?;
        state.tls_required = true;
        store.save(&state).map_err(|e| e.to_string())?;
    }
    let api_key = state.api_key.clone();
    let roots_key = state.roots_key.clone();
    let trunk = Trunk::new_with_db(
        Options {
            state,
            save: Box::new(move |state| store.save(state)),
            encoder: encode::ffmpeg(PathBuf::from(&cfg.ffmpeg)),
            decoder: encode::ffmpeg_decoder(PathBuf::from(&cfg.ffmpeg)),
            timings: Timings::default(),
            public_url: cfg.public_url.clone(),
            clock: Arc::new(SystemClock),
            activity_days: cfg.activity_days,
            browser_streams: u32::try_from(cfg.browser_streams).unwrap_or(1),
        },
        db,
    );
    trunk.configure_browser_pools(&cfg.browser_pools);
    if let Some(preset) = env("OPRY_LIBRARY_PRESET").filter(|s| !s.trim().is_empty()) {
        let setup = serde_json::from_str(&preset).map_err(|_| "OPRY_LIBRARY_PRESET needs a library definition".to_owned())?;
        trunk.install_library(setup).map_err(|e| e.to_string())?;
    }
    // Every lane of every browser pool is a root of its own.
    let sockets = crate::browser::Sockets::from_pools(&cfg.browser_pools);
    for pool in sockets.pools() {
        for (number, id) in pool.lane_ids().enumerate() {
            let name = if pool.id == crate::browser::DEFAULT_POOL {
                if number == 0 { "Browser".to_owned() } else { format!("Browser stream {}", number + 1) }
            } else if number == 0 {
                format!("Browser ({})", pool.id)
            } else {
                format!("Browser ({}) stream {}", pool.id, number + 1)
            };
            trunk.provision_browser(&id, &name).map_err(|e| e.to_string())?;
        }
    }
    trunk.migrate_books().map_err(|e| e.to_string())?;
    let doors = Doors::open(&cfg, api_key, roots_key, protection).await?;
    tracing::info!(
        version = VERSION,
        revision = REVISION,
        front = %cfg.front_addr,
        tls = doors.protection.is_some(),
        http_streams = doors.streams.is_some(),
        private = %cfg.api_addr,
        roots = %cfg.roots_addr,
        public = %cfg.public_url,
        trusted_proxies = cfg.home.trusted.len(),
        auth_mode = ?cfg.auth_mode,
        "the trunk is up"
    );
    if cfg.public_url.is_empty() {
        tracing::warn!("OPRY_PUBLIC_URL is not set: addresses are shown as paths only");
    }
    let outcome = doors.serve(&trunk, &cfg, sockets).await;
    tracing::info!("the trunk is down");
    outcome
}

/// The front, private and root sockets, plus optional HTTP streams.
struct Doors {
    front: Guarded,
    protection: Option<crate::tls::Protection>,
    streams: Option<Guarded>,
    private: Guarded,
    roots: TcpListener,
    api_key: crate::secret::Key,
    roots_key: crate::secret::Key,
}

impl Doors {
    async fn open(
        cfg: &Config,
        api_key: crate::secret::Key,
        roots_key: crate::secret::Key,
        protection: Option<crate::tls::Protection>,
    ) -> Result<Self, String> {
        let streams = match &cfg.stream_addr {
            Some(addr) => Some(Guarded::bind(addr, WRITE_STALL).await.map_err(|e| format!("open the stream port: {e}"))?),
            None => None,
        };
        let front = Guarded::bind(&cfg.front_addr, WRITE_STALL).await.map_err(|e| format!("open the front door: {e}"))?;
        let private = Guarded::bind(&cfg.api_addr, WRITE_STALL).await.map_err(|e| format!("open the private door: {e}"))?;
        let roots = TcpListener::bind(&cfg.roots_addr).await.map_err(|e| format!("open the add-on port: {e}"))?;
        let mut internal = Vec::new();
        if let Some(listener) = &streams {
            internal.push(listener.local_addr().map_err(|_| "Cannot determine the stream port.")?.port());
        }
        if let Ok(addr) = front.local_addr() {
            internal.push(addr.port());
        }
        if let Ok(addr) = private.local_addr() {
            internal.push(addr.port());
        }
        if let Ok(addr) = roots.local_addr() {
            internal.push(addr.port());
        }
        crate::homenet::set_internal_ports(&internal);
        Ok(Self { front, protection, streams, private, roots, api_key, roots_key })
    }

    /// Serves every door until the bridge is asked to stop or a door fails, then closes
    /// the trunk so that the streams end and the doors can finish.
    async fn serve(self, trunk: &Trunk, cfg: &Config, sockets: crate::browser::Sockets) -> Result<(), String> {
        let (stop, stopped) = watch::channel(false);
        let door = || api::Door { trunk: trunk.clone(), version: VERSION.to_owned(), public_url: cfg.public_url.clone(), keep_alive: Duration::from_secs(20) };
        let mut auth_svc = crate::auth::AuthService::new(
            trunk.db().clone(),
            cfg.runtime_env,
            cfg.home.trusted.clone(),
            cfg.auth_proxy_user_header.clone(),
            cfg.auth_proxy_groups_header.clone(),
        );
        auth_svc.http_speakers = self.streams.is_some();
        auth_svc.passkeys.configure(cfg.phone_origin.as_deref().unwrap_or(&cfg.public_url));
        let auth_svc = Arc::new(auth_svc);
        if cfg.auth_mode == AuthMode::Required && auth_svc.setup_required() {
            if let Some(token) = auth_svc.bootstrap_token() {
                super::complain(&format!("First-run setup is open at /setup — one-time setup token: {token}"));
            } else {
                super::complain("First-run setup is open at /setup — open Opry on your phone to create the first super admin.");
            }
        }
        // A super admin's choice on the Settings page wins over the installation's setting.
        let sampling = crate::metrics::chosen(trunk.db()).unwrap_or(cfg.metrics_enabled);
        let collector = crate::metrics::Collector::new(sampling, auth_svc.auth_failures.clone(), auth_svc.auth_lockouts.clone());
        let auth = match cfg.auth_mode {
            AuthMode::LocalOwner => AuthPolicy::LocalOwner,
            AuthMode::Required => AuthPolicy::RequiredWithService { api_key: self.api_key, auth: auth_svc },
        };
        let (front, streams) = frontdoor::with_sessions_auth_metrics(trunk.clone(), cfg.home.clone(), door(), sockets.clone(), (auth, collector.clone()));
        let mut servers = tokio::task::JoinSet::new();
        if let Some(listener) = self.streams {
            servers.spawn(serve_http(listener, streams, stopped.clone()));
        }
        let private = api::router_with_sign_in(door(), crate::browser::Controls::new(trunk.clone(), sockets.clone()), cfg.auth_mode == AuthMode::Required);
        servers.spawn(serve_http(self.private, frontdoor::private_for_home(private, &cfg.home), stopped.clone()));
        if let Some(protection) = self.protection {
            let router = frontdoor::protected(front, cfg.home.clone(), protection.proxy);
            let listener = crate::tls::Secure::new(self.front, protection);
            servers
                .spawn(async move { axum::serve(listener, router.into_make_service_with_connect_info::<Peer>()).with_graceful_shutdown(until(stopped)).await });
        } else {
            servers.spawn(serve_http(self.front, front, stopped));
        }
        // The test tone runs inside the trunk, so trying a speaker needs no setting up.
        let roots_port = self.roots.local_addr().map_or(7462, |addr| addr.port());
        #[cfg(unix)]
        let browsers: Vec<_> = sockets
            .iter()
            .map(|(root, path)| {
                tokio::spawn(crate::browser::supervise(trunk.clone(), root, path.to_string(), format!("127.0.0.1:{roots_port}"), self.roots_key.clone()))
            })
            .collect();
        trunk.set_default_direct_sync_minutes(cfg.direct_sync_minutes);
        let metrics_task = tokio::spawn(crate::metrics::sampler::run(trunk.clone(), collector));
        let upkeep_task = tokio::spawn(crate::browser::upkeep::run(trunk.clone(), sockets.clone()));
        let direct_sync_task = tokio::spawn(crate::direct::sync_loop::run(trunk.clone()));
        let tones = tone::supervise(trunk.clone(), format!("127.0.0.1:{roots_port}"), self.roots_key);
        let failed = tokio::select! {
            () = asked_to_stop() => None,
            () = rootlink::serve(self.roots, trunk.clone()) => None,
            () = trunk.run() => None,
            () = tones => None,
            ended = servers.join_next() => Some(format!("an HTTP listener stopped: {ended:?}")),
        };
        metrics_task.abort();
        upkeep_task.abort();
        direct_sync_task.abort();
        #[cfg(unix)]
        for browser in browsers {
            browser.abort();
        }
        trunk.close();
        let _ = stop.send(true);
        let finish = async { while servers.join_next().await.is_some() {} };
        let _ = tokio::time::timeout(Duration::from_secs(3), finish).await;
        failed.map_or(Ok(()), Err)
    }
}

async fn serve_http(listener: Guarded, router: axum::Router, stopped: watch::Receiver<bool>) -> std::io::Result<()> {
    axum::serve(listener, router.into_make_service_with_connect_info::<Peer>()).with_graceful_shutdown(until(stopped)).await
}

/// Fails early, in plain words, when the encoder program is not there.
async fn check_encoder(program: &str) -> Result<(), String> {
    let ran = tokio::process::Command::new(program).arg("-version").stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status().await;
    match ran {
        Ok(status) if status.success() => Ok(()),
        _ => Err(format!("the encoder {program:?} was not found or did not run; install FFmpeg or set OPRY_FFMPEG")),
    }
}

/// Completes once the bridge has been told to stop.
async fn until(mut stopped: watch::Receiver<bool>) {
    while !*stopped.borrow_and_update() {
        if stopped.changed().await.is_err() {
            return;
        }
    }
}

/// Completes on Ctrl+C, or on a terminate signal where the system has one.
async fn asked_to_stop() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        if let Ok(mut terminate) = signal(SignalKind::terminate()) {
            tokio::select! {
                _ = tokio::signal::ctrl_c() => {}
                _ = terminate.recv() => {}
            }
            return;
        }
    }
    let _ = tokio::signal::ctrl_c().await;
}
