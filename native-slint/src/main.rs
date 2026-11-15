#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod backend;
mod bus;
mod dsh_bridge;
mod preferences;
mod protocol;
mod term_session;
mod terminal;
#[cfg(windows)]
mod win_pty;

use anyhow::{Context, Result};
use backend::Backend;
use slint::{ComponentHandle, ModelRc, VecModel};
use std::{cell::RefCell, path::PathBuf, rc::Rc, sync::{Arc, Mutex, mpsc}, time::{Duration, Instant}};
slint::include_modules!();

enum Poll { Refresh, Select(String) }
struct Snapshot { tasks: Vec<backend::Task>, logs: Option<String> }

fn argument(name: &str) -> Option<String> {
    std::env::args().skip_while(|arg| arg != name).nth(1)
}

fn color(color: vt100::Color, foreground: bool) -> slint::Color {
    let rgb = match color {
        vt100::Color::Default => if foreground { (222, 228, 215) } else { (22, 27, 22) },
        vt100::Color::Rgb(r, g, b) => (r, g, b),
        vt100::Color::Idx(i) => {
            const BASE: [(u8,u8,u8); 16] = [(22,27,22),(220,100,100),(151,190,124),(218,191,126),(137,171,210),(185,151,210),(124,190,185),(222,228,215),(109,119,102),(242,140,140),(183,216,153),(242,215,155),(170,200,238),(217,184,237),(158,219,214),(247,250,241)];
            if i < 16 { BASE[i as usize] }
            else if i < 232 {
                let n=i-16; let channel=|n| if n == 0 { 0 } else { 55+40*n };
                (channel(n/36),channel(n/6%6),channel(n%6))
            } else { let n=8+10*(i-232); (n,n,n) }
        }
    };
    slint::Color::from_rgb_u8(rgb.0,rgb.1,rgb.2)
}

fn render_terminal(app: &App, state: &terminal::TerminalState) {
    let screen=state.screen();
    let (rows,cols)=screen.size();
    let data: Vec<TerminalRow>=(0..rows.get()).map(|r| {
        let cells: Vec<TerminalCell>=(0..cols.get()).map(|c| {
            let cell=screen.cell(r,c).unwrap();
            let mut fg=color(cell.fgcolor(),true); let mut bg=color(cell.bgcolor(),false);
            if cell.inverse() { std::mem::swap(&mut fg,&mut bg); }
            TerminalCell { content: cell.contents().into(), foreground: fg, background: bg,
                bold: cell.bold(), wide: cell.is_wide(), continuation: cell.is_wide_continuation() }
        }).collect();
        TerminalRow { cells: ModelRc::new(VecModel::from(cells)) }
    }).collect();
    app.set_terminal_rows(ModelRc::new(VecModel::from(data)));
    let (r,c)=screen.cursor_position();
    app.set_cursor_row(r.into()); app.set_cursor_col(c.into());
    app.set_cursor_visible(!screen.hide_cursor() && screen.scrollback() == 0);
    app.set_terminal_status(state.status.as_str().into());
    app.set_search_status(state.search_status.as_str().into());
    app.set_terminal_active(state.active);
}

fn save_snapshot(app: &App, path: &str) -> Result<()> {
    let pixels=app.window().take_snapshot().context("Slint renderer snapshot")?;
    let output: Box<dyn std::io::Write> = if path == "-" { Box::new(std::io::stdout()) }
        else { Box::new(std::fs::File::create(path).context("Create snapshot output file")?) };
    let mut encoder=png::Encoder::new(std::io::BufWriter::new(output),pixels.width(),pixels.height());
    encoder.set_color(png::ColorType::Rgba); encoder.set_depth(png::BitDepth::Eight);
    encoder.write_header()?.write_image_data(pixels.as_bytes()).context("Write PNG pixels")?;
    Ok(())
}

fn main() -> Result<()> {
    let args: Vec<String>=std::env::args().collect();
    let demo=args.iter().any(|a| a=="--demo");
    let directory=argument("--data-dir").map(PathBuf::from).or_else(|| std::env::var_os("FLEET_DATA_DIR").map(PathBuf::from))
        .unwrap_or_else(|| PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap_or_default()).join("AgentFleetDesktop"));
    let backend=if demo { None } else { Some(Backend::from_directory(&directory)) };
    if args.iter().any(|a| a=="--smoke") {
        let client=backend.unwrap()?;
        let tasks=client.tasks()?;
        let logs=tasks.first().map(|t| client.logs(&t.id)).transpose()?;
        // Counts only: do not echo task contents or credentials.
        println!("SMOKE OK: {} jobs; selected log {} bytes",tasks.len(),logs.as_ref().map_or(0,String::len));
        return Ok(());
    }
    if args.iter().any(|a| a=="--fixture-terminal-smoke") {
        let client=backend.unwrap()?;
        let state=Arc::new(Mutex::new(terminal::TerminalState::new()));
        state.lock().unwrap().active=true;
        let tx=terminal::start(client,"codex".into(),state.clone());
        let deadline=Instant::now()+Duration::from_secs(12);
        let mut sent=false;
        loop {
            let s=state.lock().unwrap();
            let text=s.screen().contents();
            if !s.active { anyhow::bail!("Terminal fixture stopped: {}",s.status); }
            if text.contains("SLINT_READY") && !sent {
                drop(s);
                tx.send(terminal::Command::Resize(100,30))?;
                tx.send(terminal::Command::Input("SLINT_INPUT\r".into()))?;
                sent=true;
            } else if sent && text.contains("ECHO:SLINT_INPUT") && s.screen().size().0.get()==30 && s.screen().size().1.get()==100 {
                assert!(text.contains("Tiếng Việt"));
                drop(s); break;
            }
            if Instant::now()>deadline { let _=tx.send(terminal::Command::Stop); anyhow::bail!("Terminal fixture timeout"); }
            std::thread::sleep(Duration::from_millis(30));
        }
        tx.send(terminal::Command::Stop)?;
        while state.lock().unwrap().active && Instant::now()<deadline { std::thread::sleep(Duration::from_millis(30)); }
        anyhow::ensure!(!state.lock().unwrap().active,"Terminal cleanup timeout");
        println!("TERMINAL SMOKE OK: ANSI, UTF-8, input, resize, session cleanup");
        return Ok(());
    }
    if args.iter().any(|a| a == "--local-pty-smoke") {
        #[cfg(windows)]
        {
            println!("{}", win_pty::run_local_pty_smoke()?);
            return Ok(());
        }
        #[cfg(not(windows))]
        {
            anyhow::bail!("--local-pty-smoke is only supported on Windows");
        }
    }
    let app=App::new()?;
    app.set_dark(args.iter().any(|a| a=="--dark"));
    if let Some(width)=argument("--width").and_then(|s| s.parse::<u32>().ok()) {
        app.window().set_size(slint::PhysicalSize::new(width,760));
    }
    let state=Arc::new(Mutex::new(terminal::TerminalState::new()));
    let sender: Rc<RefCell<Option<mpsc::Sender<terminal::Command>>>>=Rc::new(RefCell::new(None));
    let (poll_tx,poll_rx)=mpsc::channel();
    let (result_tx,result_rx)=mpsc::sync_channel::<std::result::Result<Snapshot,String>>(1);
    let mut worker=None;
    match backend {
        Some(initial) => {
            if let Err(e)=initial { app.set_error_message(e.to_string().into()); }
            let polling_directory=directory.clone();
            worker=Some(std::thread::spawn(move || {
                let mut selected=None; let mut pending=true;
                loop {
                    if pending {
                        let result=(|| -> Result<Snapshot> {
                            let polling=Backend::from_directory(&polling_directory)?;
                            let tasks=polling.tasks()?;
                            let logs=selected.as_deref().map(|id| polling.logs(id)).transpose()?;
                            Ok(Snapshot { tasks,logs })
                        })().map_err(|e| e.to_string());
                        if result_tx.send(result).is_err() { break; }
                    }
                    match poll_rx.recv_timeout(Duration::from_secs(1)) {
                        Ok(Poll::Select(id)) => selected=Some(id),
                        Ok(Poll::Refresh) | Err(mpsc::RecvTimeoutError::Timeout) => {},
                        Err(mpsc::RecvTimeoutError::Disconnected) => break,
                    }
                    pending=true;
                }
            }));
            let s=state.clone(); let tx=sender.clone();
            app.on_open_terminal(move |agent| {
                if s.lock().unwrap().active { return; }
                { let mut status=s.lock().unwrap(); *status=terminal::TerminalState::new(); status.active=true; status.status="Đang mở phiên…".into(); }
                match Backend::from_directory(&directory) {
                    Ok(client) => *tx.borrow_mut()=Some(terminal::start(client,agent.to_string(),s.clone())),
                    Err(error) => { let mut status=s.lock().unwrap(); status.active=false; status.status=error.to_string(); status.dirty=true; }
                }
            });
        }
        None => {
            app.set_loading(false);
            app.set_connection("Dữ liệu minh họa · không kết nối server".into());
            app.set_jobs(ModelRc::new(VecModel::from(vec![
                Job { id:"demo-1".into(),title:"Kiểm chứng giao diện Rust + Slint".into(),detail:"codex · running · dữ liệu minh họa".into() },
                Job { id:"demo-2".into(),title:"Đánh giá terminal và tiếng Việt".into(),detail:"qodercli · review · dữ liệu minh họa".into() },
            ])));
            app.set_logs("[status] Bản xem trước · dữ liệu minh họa\n[message] UI được vẽ bằng Slint, không dùng WebView.\n[message] Jobs và nhật ký thật được đọc từ API Fleet khi kết nối.\n[message] Terminal ANSI: màu, con trỏ, alternate screen và resize.\n[message] Backend Node.js vẫn được giữ trong giai đoạn thử nghiệm.".into());
            let mut s=state.lock().unwrap();
            s.status="Terminal minh họa · không có tiến trình agent".into();
            s.buffer.feed_bytes("\x1b[32mAgent Fleet\x1b[0m  ·  Rust + Slint\r\n\r\n\x1b[1mTerminal ANSI native\x1b[0m\r\nTiếng Việt: công việc, nhật ký, đánh giá.\r\n\r\n\x1b[31m● lỗi\x1b[0m   \x1b[33m● đang chạy\x1b[0m   \x1b[36m● kết nối\x1b[0m\r\n\r\n> ".as_bytes());
        }
    }
    { let tx=poll_tx.clone(); app.on_refresh(move || { let _=tx.send(Poll::Refresh); }); }
    { let tx=poll_tx.clone(); app.on_select_job(move |id| { let _=tx.send(Poll::Select(id.to_string())); }); }
    { let tx=sender.clone(); app.on_close_terminal(move || { if let Some(tx)=tx.borrow().as_ref() { let _=tx.send(terminal::Command::Stop); } }); }
    { let tx=sender.clone(); let s=state.clone(); app.on_terminal_key(move |text,ctrl,alt,shift| {
        let application=s.lock().unwrap().screen().application_cursor();
        if let (Some(tx),Some(data))=(tx.borrow().as_ref(),terminal::key(&text,ctrl,alt,shift,application)) { let _=tx.send(terminal::Command::Input(data)); }
    }); }
    { let tx=sender.clone(); app.on_paste(move |text| { if let Some(tx)=tx.borrow().as_ref() { let _=tx.send(terminal::Command::Paste(text.to_string())); } }); }
    { let tx=sender.clone(); let s=state.clone(); app.on_scroll_terminal(move |delta| {
        let sent=tx.borrow().as_ref().is_some_and(|tx| tx.send(terminal::Command::Scroll(delta)).is_ok());
        if !sent { let mut s=s.lock().unwrap(); s.buffer.scroll_lines(delta); s.dirty=true; }
    }); }
    { let tx=sender.clone(); let s=state.clone(); app.on_search_terminal(move |query| {
        let query=query.to_string();
        let sent=tx.borrow().as_ref().is_some_and(|tx| tx.send(terminal::Command::Search(query.clone())).is_ok());
        if !sent { s.lock().unwrap().apply_search(query); }
    }); }
    { let weak=app.as_weak(); let s=state.clone(); app.on_copy_screen(move || {
        if let Some(app)=weak.upgrade() { app.set_screen_text(s.lock().unwrap().screen().contents().into()); app.set_show_screen_text(!app.get_show_screen_text()); }
    }); }
    if args.iter().any(|a| a=="--terminal") { app.set_show_terminal(true); }
    let timer=slint::Timer::default();
    let weak=app.as_weak(); let s=state.clone(); let tx=sender.clone(); let mut last_size=(0,0);
    timer.start(slint::TimerMode::Repeated,Duration::from_millis(33),move || {
        let Some(app)=weak.upgrade() else { return; };
        if let Ok(result)=result_rx.try_recv() {
            app.set_loading(false);
            match result {
                Ok(snapshot) => {
                    app.set_error_message("".into());
                    app.set_connection(format!("Đã kết nối · {} công việc",snapshot.tasks.len()).into());
                    app.set_jobs(ModelRc::new(VecModel::from(snapshot.tasks.into_iter().map(|t| Job { id:t.id.into(), title:t.title.into(), detail:format!("{} · {}",t.agent,t.status).into() }).collect::<Vec<_>>())));
                    if let Some(logs)=snapshot.logs { app.set_logs(logs.into()); }
                }
                Err(error) => { app.set_connection("Lỗi kết nối".into()); app.set_error_message(error.into()); },
            }
        }
        if app.get_show_terminal() {
            let size=(app.get_columns().clamp(10,300) as u16,app.get_rows().clamp(3,100) as u16);
            let parser_size=s.lock().unwrap().screen().size();
            if size!=last_size || parser_size.0.get()!=size.1 || parser_size.1.get()!=size.0 {
                last_size=size;
                let sent=tx.borrow().as_ref().is_some_and(|tx| tx.send(terminal::Command::Resize(size.0,size.1)).is_ok());
                if !sent { let mut s=s.lock().unwrap(); if s.buffer.resize_if_changed(size.0,size.1) { s.dirty=true; } }
            }
            let mut s=s.lock().unwrap(); if s.dirty { render_terminal(&app,&s); s.dirty=false; }
        }
    });
    let capture_timer=slint::Timer::default();
    let capture_error=Rc::new(RefCell::new(None));
    if let Some(path)=argument("--capture") {
        let weak=app.as_weak(); let error=capture_error.clone();
        capture_timer.start(slint::TimerMode::SingleShot,Duration::from_secs(2),move || {
            if let Some(app)=weak.upgrade() {
                if let Err(e)=save_snapshot(&app,&path) { *error.borrow_mut()=Some(format!("Capture failed: {e:#}")); }
            }
            let _=slint::quit_event_loop();
        });
    }
    if let Some(agent)=argument("--open-agent") { app.set_show_terminal(true); app.invoke_open_terminal(agent.into()); }
    app.run()?;
    timer.stop();
    if let Some(tx)=sender.borrow_mut().take() { let _=tx.send(terminal::Command::Stop); }
    drop(poll_tx);
    // Callbacks still own poll senders; dropping the app releases them.
    drop(app);
    // Avoid blocking shutdown on a full snapshot queue; its receiver belongs to the timer.
    drop(timer);
    if let Some(worker)=worker { let _=worker.join(); }
    // Allow owned terminal DELETE cleanup to finish, rather than abandon its worker.
    let deadline=Instant::now()+Duration::from_secs(5);
    while state.lock().unwrap().active && Instant::now()<deadline { std::thread::sleep(Duration::from_millis(20)); }
    if let Some(error)=capture_error.borrow_mut().take() { anyhow::bail!(error); }
    Ok(())
}
