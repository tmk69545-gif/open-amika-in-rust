//! Native cross-platform transparent frameless always-on-top WebView for `openamika-pet`
//! powered by `tao` + `wry` (`Linux` WebKitGTK, `Windows` WebView2, `macOS` WKWebView).

#![cfg(feature = "pet-webview")]
#![forbid(unsafe_code)]

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::json;
use tao::dpi::{LogicalPosition, LogicalSize};
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder};
use tao::platform::run_return::EventLoopExtRunReturn;
use tao::window::WindowBuilder;
use wry::{PermissionKind, PermissionResponse, WebContext, WebViewBuilder};

use crate::geometry::{
    DEFAULT_SIZE, Geometry, GeometrySaver, MARGIN, MIN_SIZE, load_geometry, same_origin, zoomed,
};
use crate::ipc::{HandoverState, InstanceGuard, pid_alive, proc_stat, reachable};
use crate::window::open_url_in_browser;

const PET_INIT_JS: &str = r#"(function () {
  if (window.pywebview && window.pywebview.api) return;
  let seq = 0;
  const pending = new Map();
  window.__amikaPetResolve = function (id, ok, val) {
    const entry = pending.get(id);
    if (!entry) return;
    pending.delete(id);
    if (ok) entry.resolve(val);
    else entry.reject(new Error(String(val || "pet bridge error")));
  };
  function call(op, payload) {
    return new Promise((resolve, reject) => {
      const id = ++seq;
      pending.set(id, { resolve, reject });
      try {
        window.ipc.postMessage(JSON.stringify({ id, op, payload: payload || null }));
      } catch (err) {
        pending.delete(id);
        reject(err);
      }
    });
  }
  window.pywebview = {
    platform: "rust-wry",
    api: {
      handover: () => call("handover"),
      handover_done: (error) => call("handover_done", { error: error || null }),
      start_move: () => call("start_move"),
      zoom: (factor) => call("zoom", { factor }),
      full_page: () => call("full_page"),
      close: () => call("close"),
    },
  };
  window.dispatchEvent(new Event("pywebviewready"));
})();"#;

#[derive(Debug)]
enum PetUserEvent {
    Tick,
    JsCall(String),
}

#[derive(Debug, Deserialize)]
struct JsReq {
    id: u64,
    op: String,
    #[serde(default)]
    payload: serde_json::Value,
}

fn default_bottom_right_geo(
    mon_pos: (i32, i32),
    mon_size: (i32, i32),
    (w, h): (i32, i32),
) -> Geometry {
    let x = mon_pos.0 + (mon_size.0 - w - MARGIN).max(0);
    let y = mon_pos.1 + (mon_size.1 - h - MARGIN).max(0);
    Geometry {
        x,
        y,
        width: w,
        height: h,
    }
}

fn resolve_js(webview: &wry::WebView, id: u64, ok: bool, val: &serde_json::Value) {
    let val_json = serde_json::to_string(val).unwrap_or_else(|_| "null".into());
    let script = format!("window.__amikaPetResolve({id}, {ok}, {val_json});");
    let _ = webview.evaluate_script(&script);
}

pub fn run_native_pet(
    root: &Path,
    _name: &str,
    base_url: &str,
    target_url: &str,
    mut handover: HandoverState,
    close_with_pid: Option<u32>,
    mut guard: InstanceGuard,
) -> Result<(), String> {
    let geo_path = root.join("logs").join("pet-window").join("window.json");
    let saved_geo = load_geometry(&geo_path);
    let profile_dir = root.join("logs").join("pet-window").join("webview-profile");
    let _ = std::fs::create_dir_all(&profile_dir);

    let mut event_loop = EventLoopBuilder::<PetUserEvent>::with_user_event().build();

    let initial_geo = if let Some(g) = saved_geo {
        g
    } else if let Some(mon) = event_loop.primary_monitor() {
        let sf = mon.scale_factor();
        let pos = mon.position().to_logical::<i32>(sf);
        let sz = mon.size().to_logical::<i32>(sf);
        default_bottom_right_geo((pos.x, pos.y), (sz.width, sz.height), DEFAULT_SIZE)
    } else {
        Geometry {
            x: MARGIN,
            y: MARGIN,
            width: DEFAULT_SIZE.0,
            height: DEFAULT_SIZE.1,
        }
    };

    #[allow(unused_mut)]
    let mut wb = WindowBuilder::new()
        .with_title("Amika")
        .with_transparent(true)
        .with_decorations(false)
        .with_always_on_top(true)
        .with_inner_size(LogicalSize::new(
            f64::from(initial_geo.width),
            f64::from(initial_geo.height),
        ))
        .with_min_inner_size(LogicalSize::new(
            f64::from(MIN_SIZE.0),
            f64::from(MIN_SIZE.1),
        ))
        .with_position(LogicalPosition::new(
            f64::from(initial_geo.x),
            f64::from(initial_geo.y),
        ));

    #[cfg(target_os = "linux")]
    {
        use tao::platform::unix::WindowBuilderExtUnix;
        wb = wb.with_skip_taskbar(true).with_transparent_draw(true);
    }
    #[cfg(target_os = "windows")]
    {
        use tao::platform::windows::WindowBuilderExtWindows;
        wb = wb.with_skip_taskbar(true).with_undecorated_shadow(false);
    }
    #[cfg(target_os = "macos")]
    {
        use tao::platform::macos::WindowBuilderExtMacOS;
        wb = wb.with_has_shadow(false);
    }

    let window = wb
        .build(&event_loop)
        .map_err(|e| format!("failed to build native pet window: {e}"))?;

    let mut web_ctx = WebContext::new(Some(profile_dir));
    let nav_base = base_url.to_string();
    let ipc_proxy = event_loop.create_proxy();

    let wvb = WebViewBuilder::new_with_web_context(&mut web_ctx)
        .with_transparent(true)
        .with_background_color((0, 0, 0, 0))
        .with_autoplay(true)
        .with_url(target_url)
        .with_initialization_script(PET_INIT_JS)
        .with_navigation_handler(move |url| {
            same_origin(&url, &nav_base)
                || url.starts_with("about:")
                || url.starts_with("blob:")
                || url.starts_with("data:")
        })
        .with_permission_handler(|kind| match kind {
            PermissionKind::Microphone
            | PermissionKind::Camera
            | PermissionKind::Autoplay
            | PermissionKind::ClipboardRead => PermissionResponse::Allow,
            _ => PermissionResponse::Deny,
        })
        .with_ipc_handler(move |req| {
            let _ = ipc_proxy.send_event(PetUserEvent::JsCall(req.body().to_string()));
        });

    #[cfg(target_os = "linux")]
    let webview = {
        use tao::platform::unix::WindowExtUnix;
        use wry::WebViewBuilderExtUnix;
        let vbox = window
            .default_vbox()
            .ok_or_else(|| "missing GTK default vbox container".to_string())?;
        wvb.build_gtk(vbox)
            .map_err(|e| format!("failed to build GTK webview: {e}"))?
    };

    #[cfg(not(target_os = "linux"))]
    let webview = wvb
        .build(&window)
        .map_err(|e| format!("failed to build platform webview: {e}"))?;

    let mut saver = GeometrySaver::new(
        geo_path,
        Some(initial_geo.x),
        Some(initial_geo.y),
        initial_geo.width,
        initial_geo.height,
        Duration::from_millis(600),
    );
    let parent_start = close_with_pid.and_then(|pid| proc_stat(pid).map(|s| s.1));
    let start = Instant::now();
    let mut marked_ready = false;
    let mut open_full_page = false;

    let stop_tick = Arc::new(AtomicBool::new(false));
    let stop_clone = Arc::clone(&stop_tick);
    let tick_proxy = event_loop.create_proxy();
    let ticker = std::thread::spawn(move || {
        while !stop_clone.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_millis(140));
            if tick_proxy.send_event(PetUserEvent::Tick).is_err() {
                break;
            }
        }
    });

    let _rc = event_loop.run_return(|event, _, control_flow| {
        *control_flow = ControlFlow::Wait;
        match event {
            Event::WindowEvent {
                event: WindowEvent::CloseRequested,
                ..
            } => {
                saver.flush();
                *control_flow = ControlFlow::Exit;
            }
            Event::WindowEvent {
                event: WindowEvent::Moved(pos),
                ..
            } => {
                let lp = pos.to_logical::<i32>(window.scale_factor());
                saver.moved(lp.x, lp.y);
            }
            Event::WindowEvent {
                event: WindowEvent::Resized(size),
                ..
            } => {
                let ls = size.to_logical::<i32>(window.scale_factor());
                saver.resized(ls.width, ls.height);
            }
            Event::UserEvent(PetUserEvent::Tick) => {
                if guard.poll_close_command() {
                    saver.flush();
                    *control_flow = ControlFlow::Exit;
                    return;
                }
                if let Some(pid) = close_with_pid
                    && !pid_alive(pid, parent_start)
                {
                    saver.flush();
                    *control_flow = ControlFlow::Exit;
                    return;
                }
                if !marked_ready
                    && (reachable(base_url, Duration::from_millis(400))
                        || start.elapsed() > Duration::from_secs(3))
                {
                    let _ = guard.mark_ready();
                    marked_ready = true;
                }
                saver.poll_flush();
            }
            Event::UserEvent(PetUserEvent::JsCall(raw)) => {
                let Ok(req) = serde_json::from_str::<JsReq>(&raw) else {
                    return;
                };
                match req.op.as_str() {
                    "handover" => {
                        let out = json!({
                            "power": handover.power,
                            "mic": handover.mic,
                            "camera": handover.camera,
                            "voice_output": handover.voice_output,
                        });
                        handover.power = false;
                        handover.mic = false;
                        handover.camera = false;
                        let _ = guard.mark_ready();
                        marked_ready = true;
                        resolve_js(&webview, req.id, true, &out);
                    }
                    "handover_done" => {
                        let err = req
                            .payload
                            .get("error")
                            .and_then(|v| v.as_str())
                            .map(str::trim)
                            .filter(|s| !s.is_empty());
                        resolve_js(&webview, req.id, true, &json!(true));
                        if let Some(msg) = err {
                            eprintln!("pet: handover failed: {msg}");
                            saver.flush();
                            *control_flow = ControlFlow::Exit;
                        }
                    }
                    "start_move" => {
                        let ok = window.drag_window().is_ok();
                        resolve_js(&webview, req.id, true, &json!(ok));
                    }
                    "zoom" => {
                        let factor = req
                            .payload
                            .get("factor")
                            .and_then(|v| v.as_f64())
                            .unwrap_or(1.0);
                        let sf = window.scale_factor();
                        let cur_pos = window
                            .outer_position()
                            .unwrap_or_default()
                            .to_logical::<i32>(sf);
                        let cur_sz = window.inner_size().to_logical::<i32>(sf);
                        let max_h = window
                            .current_monitor()
                            .map(|m| m.size().to_logical::<i32>(m.scale_factor()).height)
                            .unwrap_or(1080)
                            .max(MIN_SIZE.1);
                        let (nx, ny, nw, nh) = zoomed(
                            (cur_pos.x, cur_pos.y, cur_sz.width, cur_sz.height),
                            factor,
                            MIN_SIZE,
                            max_h,
                        );
                        window
                            .set_outer_position(LogicalPosition::new(f64::from(nx), f64::from(ny)));
                        window.set_inner_size(LogicalSize::new(f64::from(nw), f64::from(nh)));
                        saver.moved(nx, ny);
                        saver.resized(nw, nh);
                        resolve_js(&webview, req.id, true, &json!(true));
                    }
                    "full_page" => {
                        open_full_page = true;
                        resolve_js(&webview, req.id, true, &json!(true));
                        saver.flush();
                        *control_flow = ControlFlow::Exit;
                    }
                    "close" => {
                        resolve_js(&webview, req.id, true, &json!(true));
                        saver.flush();
                        *control_flow = ControlFlow::Exit;
                    }
                    _ => {
                        resolve_js(&webview, req.id, false, &json!("unknown pet op"));
                    }
                }
            }
            _ => {}
        }
    });

    stop_tick.store(true, Ordering::Relaxed);
    let _ = ticker.join();
    drop(webview);
    drop(window);
    drop(guard);
    saver.flush();

    if open_full_page {
        let full = format!("{}/use", base_url.trim_end_matches('/'));
        open_url_in_browser(&full);
    }
    Ok(())
}
