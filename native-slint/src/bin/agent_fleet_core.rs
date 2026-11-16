use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result};

use agent_fleet_core::core::http_server::HttpServer;
use agent_fleet_core::core::lock::ProfileLock;
use agent_fleet_core::core::service::TaskService;
use agent_fleet_core::core::store::Store;
use agent_fleet_core::core::{now_ms, random_uuid_v4, CoreBus, CorePaths};

#[link(name = "kernel32")]
unsafe extern "system" {
    fn SetConsoleCtrlHandler(
        handler_routine: Option<unsafe extern "system" fn(u32) -> i32>,
        add: i32,
    ) -> i32;
}

static GLOBAL_SHUTDOWN: Mutex<Option<Box<dyn Fn() + Send + Sync + 'static>>> = Mutex::new(None);

unsafe extern "system" fn ctrl_handler(ctrl_type: u32) -> i32 {
    // 0 = CTRL_C_EVENT, 1 = CTRL_BREAK_EVENT, 2 = CTRL_CLOSE_EVENT
    if ctrl_type == 0 || ctrl_type == 1 || ctrl_type == 2 {
        if let Ok(guard) = GLOBAL_SHUTDOWN.lock() {
            if let Some(ref trigger) = *guard {
                trigger();
                return 1;
            }
        }
    }
    0
}

fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let mut data_dir_arg: Option<PathBuf> = None;
    let mut port_arg: Option<u16> = None;
    let mut fake_agent_script_arg: Option<PathBuf> = None;
    let mut print_ready = false;

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--data-dir" => {
                let val = args
                    .next()
                    .ok_or_else(|| anyhow::anyhow!("Missing value for --data-dir"))?;
                data_dir_arg = Some(PathBuf::from(val));
            }
            "--port" => {
                let val = args
                    .next()
                    .ok_or_else(|| anyhow::anyhow!("Missing value for --port"))?;
                let p: u16 = val.parse().context("Invalid --port value")?;
                port_arg = Some(p);
            }
            "--fake-agent-script" => {
                let val = args
                    .next()
                    .ok_or_else(|| anyhow::anyhow!("Missing value for --fake-agent-script"))?;
                fake_agent_script_arg = Some(PathBuf::from(val));
            }
            "--print-ready" => {
                print_ready = true;
            }
            _ => {
                anyhow::bail!("Unknown argument: {arg}");
            }
        }
    }

    let paths = match data_dir_arg {
        Some(dir) => CorePaths::from_dir(dir)?,
        None => CorePaths::resolve_default()?,
    };

    fs::create_dir_all(&paths.data_dir)?;
    let instance_id = random_uuid_v4()?;

    // Acquire profile lock before opening SQLite or touching token
    let mut lock = ProfileLock::acquire(&paths, &instance_id)?;

    let token = paths.read_or_create_token()?;
    let config = paths.load_config()?;

    let port = port_arg
        .or_else(|| {
            std::env::var("FLEET_SERVER_PORT")
                .ok()
                .and_then(|p| p.parse().ok())
        })
        .unwrap_or(config.port);

    let fake_agent_script = fake_agent_script_arg.or_else(|| {
        std::env::var("FLEET_FAKE_AGENT_SCRIPT")
            .ok()
            .map(PathBuf::from)
    });

    let store = Arc::new(Store::open(paths.clone())?);
    let bus = CoreBus::new();
    let service = TaskService::new(
        store.clone(),
        bus.clone(),
        paths.clone(),
        config,
        fake_agent_script,
    );

    // Run recovery BEFORE opening HTTP port
    service.recover()?;

    // Bind HTTP/1.1 and WebSocket server
    let server = HttpServer::bind(
        port,
        token,
        instance_id,
        store.clone(),
        service.clone(),
        bus,
    )?;
    let bound_port = server.port();
    let url = format!("http://127.0.0.1:{bound_port}");
    lock.write_server_info(&url, bound_port, now_ms())?;

    println!("Agent fleet server on http://127.0.0.1:{bound_port}");
    let _ = std::io::stdout().flush();

    if print_ready {
        println!("READY");
        let _ = std::io::stdout().flush();
    }

    // Install Win32 console control handler for Ctrl+C / Ctrl+Break
    let handle = server.handle();
    {
        let mut guard = GLOBAL_SHUTDOWN.lock().unwrap();
        *guard = Some(Box::new(move || {
            handle.request_shutdown();
        }));
    }
    unsafe {
        SetConsoleCtrlHandler(Some(ctrl_handler), 1);
    }

    // Run server accept loop until shutdown
    server.run();

    // Clean shutdown sequence
    server.pty_manager().kill_all();
    server.dashboard_terminals().close_all();
    service.close();
    // Release the server/service's Store references before releasing the profile lock.
    drop(server);
    drop(service);
    drop(store);
    lock.release();

    Ok(())
}
