//! Single-threaded browser shell. GPU initialization yields to the browser; winit owns
//! demand-driven rAF and its device-pixel-content-box ResizeObserver (with DPR fallback).
use std::{cell::RefCell, rc::Rc, sync::{Arc, atomic::Ordering}, time::Duration};
use wasm_bindgen::{JsCast, closure::Closure};
use winit::{application::ApplicationHandler, event::WindowEvent, event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy},
    platform::web::{EventLoopExtWebSys, WindowAttributesExtWebSys, WindowExtWebSys}, window::{Window, WindowId}};
use crate::{App, Runtime, Env, render::{Gpu, Renderer}, time::Instant};
mod input;
mod page;
pub(crate) mod platform;

thread_local! { static INSETS: std::cell::Cell<[f32; 4]> = const { std::cell::Cell::new([0.0; 4]) }; }

pub(crate) fn safe_area() -> [f32; 4] { INSETS.get() }

/// Open an HTTP(S) or mail link in a new browser tab. Call from a user input handler;
/// browser popup policy applies. The new page receives no opener or referrer.
pub fn open_url(url: &str) -> Result<(), String> {
    let url = crate::open_url::check(url).map_err(|e| e.to_string())?;
    platform::open_link(&url).map_err(|e| format!("{e:?}"))
}

/// Open a link in this tab, as `Tx::open_url_same_tab` does: a link on the page's origin goes
/// to the app's `App::same_tab_router` first, and the browser loads it with `location.assign`
/// unless the router handled it. A link without a scheme (`/notes/42`) is relative to the page.
pub fn open_url_same_tab(url: &str) -> Result<(), String> {
    let url = crate::open_url::check_same_tab(url).map_err(|e| e.to_string())?;
    let resolved = platform::resolve_link(&url).map_err(|e| format!("{e:?}"))?;
    let href = resolved.get(0).as_string().unwrap_or_default();
    if resolved.get(1).is_truthy() && page::route(&href) { return Ok(()); }
    platform::assign_link(&href).map_err(|e| format!("{e:?}"))
}

#[derive(Clone, Copy)]
enum Wake { Ready, App, DeviceLost(crate::compose::DeviceKey), ContextLost, ContextRestored }

/// Tells the event loop when the browser takes a WebGL2 context away and gives it back.
struct ContextWatch { canvas: web_sys::HtmlCanvasElement, listeners: [(&'static str, Closure<dyn FnMut(web_sys::Event)>); 2] }

impl ContextWatch {
    fn new(canvas: web_sys::HtmlCanvasElement, proxy: &EventLoopProxy<Wake>) -> Self {
        let listeners = [("webglcontextlost", Wake::ContextLost), ("webglcontextrestored", Wake::ContextRestored)].map(|(name, wake)| {
            let proxy = proxy.clone();
            let listener = Closure::<dyn FnMut(web_sys::Event)>::new(move |event: web_sys::Event| {
                // Without this the browser never restores the context.
                event.prevent_default();
                let _ = proxy.send_event(wake);
            });
            let _ = canvas.add_event_listener_with_callback(name, listener.as_ref().unchecked_ref());
            (name, listener)
        });
        Self { canvas, listeners }
    }
}

impl Drop for ContextWatch {
    fn drop(&mut self) {
        for (name, listener) in &self.listeners {
            let _ = self.canvas.remove_event_listener_with_callback(name, listener.as_ref().unchecked_ref());
        }
    }
}

pub(crate) fn run<S: 'static>(app: App<S>) -> Result<(), String> {
    if !app.overlays.is_empty() || !app.windows.is_empty() {
        return Err("web supports one canvas; overlays and multiple windows are unsupported".into());
    }
    if !app.open || app.on_window.is_some() || app.on_ready.is_some() {
        return Err("web does not support windowless apps or native window hooks".into());
    }
    console_error_panic_hook::set_once();
    page::start(quitting(&app.shared), Box::new(move || spawn(app)))
}

fn quitting<S: 'static>(shared: &Arc<crate::app::Shared<S>>) -> Box<dyn Fn() -> bool> {
    let shared = shared.clone();
    Box::new(move || shared.quitting.load(Ordering::Acquire))
}

fn spawn<S: 'static>(mut app: App<S>) -> Result<(), String> {
    if app.shared.quitting.load(Ordering::Acquire) { return Ok(()); }
    let event_loop = EventLoop::<Wake>::with_user_event().build().map_err(|e| e.to_string())?;
    event_loop.set_control_flow(ControlFlow::Wait);
    let proxy = event_loop.create_proxy();
    let shared = app.shared.clone();
    let wake = proxy.clone();
    shared.connect(Arc::new(move || { let _ = wake.send_event(Wake::App); }));
    page::occupy(quitting(&shared), app.same_tab_router.take());
    event_loop.spawn_app(Browser { app: Some(app), shared, proxy, window: None, embedded: false, owns_canvas: true,
        borrowed: page::Borrowed::default(), pending: Rc::default(), running: Rc::default() });
    Ok(())
}

struct Browser<S: 'static> {
    app: Option<App<S>>,
    shared: Arc<crate::app::Shared<S>>,
    proxy: EventLoopProxy<Wake>,
    window: Option<Arc<Window>>,
    /// Inline in the page at its parent's width, rather than covering the viewport.
    embedded: bool,
    /// Rune made the canvas (no `App::canvas_id`), so it removes it when the app ends.
    owns_canvas: bool,
    borrowed: page::Borrowed,
    pending: Rc<RefCell<Option<Result<(Gpu, wgpu::Surface<'static>), String>>>>,
    running: Rc<RefCell<Option<Running<S>>>>,
}

#[derive(Clone, Copy, PartialEq)]
enum Recovery {
    Drawing,
    Lost(Instant),
    Acquiring(Instant),
}

struct Running<S: 'static> {
    gpu: Gpu,
    surface: wgpu::Surface<'static>,
    config: wgpu::SurfaceConfiguration,
    renderer: Renderer,
    recovery: Recovery,
    retries: Vec<Instant>,
    /// Present when the canvas draws through WebGL2.
    context: Option<ContextWatch>,
    rt: Runtime<S>,
    shared: Arc<crate::app::Shared<S>>,
    clock: crate::frame::clock::FrameClock,
    compositor: Option<Box<dyn crate::Compositor<S>>>,
    on_frame_drawn: Option<crate::frame::encoded::OnFrameDrawn<S>>,
    suspended: bool,
    embedded: bool,
    cursor: crate::cursor::os::OsCursor,
    _menus: crate::native_menu::Guard<S>,
    shortcuts: crate::shortcuts::Guard,
    input: input::Bridge<S>,
    clipboard: crate::clipboard::Client,
}

impl<S: 'static> Running<S> {
    /// Ends the app: listeners off the page, then the GPU device, which the WebGPU backend
    /// doesn't destroy on drop.
    fn close(self) {
        self.shared.visible.store(false, Ordering::Release);
        let device = self.gpu.device.clone();
        drop(self);
        device.destroy();
    }

    pub(super) fn resize_surface(&mut self, window: &Window, size: winit::dpi::PhysicalSize<u32>, scale: f32) {
        self.rt.native_geometry_valid = false;
        let size = window.canvas().map_or(size, |c| canvas_physical(&c, size, scale));
        self.suspended = size.width == 0 || size.height == 0;
        if self.suspended { return; }
        let max_dim = self.gpu.device.limits().max_texture_dimension_2d.max(1);
        let width = size.width.min(max_dim);
        let height = size.height.min(max_dim);
        if self.config.width != width || self.config.height != height {
            self.config.width = width;
            self.config.height = height;
            if self.recovery == Recovery::Drawing { self.surface.configure(&self.gpu.device, &self.config); }
        }
        self.rt.set_viewport((width as f32 / scale, height as f32 / scale), scale);
    }

    pub(super) fn apply_frame_requests(&mut self, window: &Window) {
        if !self.embedded
            && let Some(title) = self.rt.window_title.take_change()
            && let Some(doc) = web_sys::window().and_then(|w| w.document())
        {
            doc.set_title(title);
        }
        if let Some(req) = self.rt.window_frame.take()
            && let Some((_, h)) = req.size
            && let Some(canvas) = window.canvas()
        {
            self.rt.native_geometry_valid = false;
            let _ = canvas.style().set_property("height", &format!("{h}px"));
        }
    }
}

/// The canvas's size in device pixels: its CSS box times `scale` when the browser's own
/// `devicePixelContentBoxSize` (what winit reports) disagrees, as Chromium's emulated device
/// scale does by reporting CSS pixels. Trusting it would lay out at a fraction of the box.
fn canvas_physical(canvas: &web_sys::HtmlCanvasElement, reported: winit::dpi::PhysicalSize<u32>, scale: f32) -> winit::dpi::PhysicalSize<u32> {
    let rect = canvas.get_bounding_client_rect();
    let (w, h) = (rect.width() as f32, rect.height() as f32);
    if w <= 0.0 || h <= 0.0 { return reported; }
    let fix = |got: u32, css: f32| { let want = (css * scale).round().max(1.0); if (got as f32 - want).abs() > scale.ceil() + 1.0 { want as u32 } else { got } };
    winit::dpi::PhysicalSize::new(fix(reported.width, w), fix(reported.height, h))
}

fn error(message: &str, target: Option<&web_sys::HtmlCanvasElement>, embedded: bool) {
    web_sys::console::error_1(&message.into());
    if let Some(document) = web_sys::window().and_then(|w| w.document()) {
        if let Ok(label) = document.create_element("pre") {
            label.set_text_content(Some(message));
            if embedded && let Some(canvas) = target && let Some(parent) = canvas.parent_element() {
                let _ = label.set_attribute("style", "margin:0;padding:16px;white-space:pre-wrap;background:Canvas;color:CanvasText;border:1px solid #444;border-radius:8px");
                let _ = parent.insert_before(&label, Some(canvas));
                return;
            }
            if let Some(body) = document.body() {
                let _ = label.set_attribute("style", "position:fixed;inset:0;z-index:1;padding:24px;white-space:pre-wrap;background:Canvas;color:CanvasText");
                let _ = body.append_child(&label);
            }
        }
    }
}

async fn try_backend(canvas: &web_sys::HtmlCanvasElement, backends: wgpu::Backends, features: wgpu::Features, webgl: bool)
    -> Result<(Gpu, wgpu::Surface<'static>), String> {
    let mut descriptor = wgpu::InstanceDescriptor::new_without_display_handle();
    descriptor.backends = backends;
    let instance = wgpu::Instance::new(descriptor);
    let surface = |instance: &wgpu::Instance| instance.create_surface(wgpu::SurfaceTarget::Canvas(canvas.clone())).map_err(|e| e.to_string());
    let options = |compatible_surface| wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::LowPower, compatible_surface,
        force_fallback_adapter: false, apply_limit_buckets: false,
    };
    // A canvas gives out one kind of context, so WebGPU claims it only once it has a device:
    // a failed adapter or device leaves the canvas free for WebGL2. WebGL2 needs its surface first.
    let early = if webgl { Some(surface(&instance)?) } else { None };
    let adapter = instance.request_adapter(&options(early.as_ref())).await.map_err(|e| e.to_string())?;
    let required_limits = if webgl {
        wgpu::Limits::downlevel_webgl2_defaults().using_resolution(adapter.limits())
    } else {
        wgpu::Limits::default().using_resolution(adapter.limits())
    };
    let (device, queue) = adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("rune web"), required_features: adapter.features() & features,
        required_limits, experimental_features: Default::default(),
        memory_hints: Default::default(), trace: Default::default(),
    }).await.map_err(|e| format!("GPU device: {e}"))?;
    let surface = match early { Some(surface) => surface, None => surface(&instance)? };
    Ok((Gpu { instance, adapter, device, queue }, surface))
}

/// Set for the rest of the page's session once WebGPU kept losing its device.
#[cfg(feature = "webgl")]
const WEBGL_ONLY: &str = "rune-webgl";

/// Loads the page again to draw with WebGL2, once: a canvas cannot change its kind of context.
#[cfg(feature = "webgl")]
fn reload_with_webgl() -> bool {
    let Some(page) = web_sys::window() else { return false };
    let Ok(Some(session)) = page.session_storage() else { return false };
    matches!(session.get_item(WEBGL_ONLY), Ok(None))
        && session.set_item(WEBGL_ONLY, "1").is_ok()
        && page.location().reload().is_ok()
}
#[cfg(not(feature = "webgl"))]
fn reload_with_webgl() -> bool { false }

async fn gpu(canvas: web_sys::HtmlCanvasElement, features: wgpu::Features) -> Result<(Gpu, wgpu::Surface<'static>), String> {
    #[cfg(feature = "webgl")]
    if web_sys::window().and_then(|page| page.session_storage().ok()?).is_some_and(|session| matches!(session.get_item(WEBGL_ONLY), Ok(Some(_))))
        && let Ok(pair) = try_backend(&canvas, wgpu::Backends::GL, features, true).await { return Ok(pair); }
    match try_backend(&canvas, wgpu::Backends::BROWSER_WEBGPU, features, false).await {
        Ok(pair) => Ok(pair),
        #[cfg(feature = "webgl")]
        Err(webgpu_err) => try_backend(&canvas, wgpu::Backends::GL, features, true)
            .await
            .map_err(|gl_err| format!("WebGPU ({webgpu_err}) and WebGL2 ({gl_err}) unavailable")),
        #[cfg(not(feature = "webgl"))]
        Err(e) => Err(format!("WebGPU adapter unavailable (HTTPS and WebGPU are required): {e}")),
    }
}

impl<S: 'static> Browser<S> {
    fn acquire(&self, canvas: web_sys::HtmlCanvasElement, features: wgpu::Features, webgl: bool) {
        let pending = Rc::downgrade(&self.pending);
        let proxy = self.proxy.clone();
        let starting = self.app.is_some();
        wasm_bindgen_futures::spawn_local(async move {
            // The canvas keeps its first kind of context, so a recovery cannot change backend.
            let result = if starting { gpu(canvas, features).await }
                else { try_backend(&canvas, if webgl { wgpu::Backends::GL } else { wgpu::Backends::BROWSER_WEBGPU }, features, webgl).await };
            // Another loss or a closed window retires the slot for this request.
            let Some(pending) = pending.upgrade() else {
                if let Ok((gpu, _)) = result { gpu.device.destroy(); }
                return;
            };
            *pending.borrow_mut() = Some(result);
            if proxy.send_event(Wake::Ready).is_err()
                && let Some(Ok((gpu, _))) = pending.borrow_mut().take() { gpu.device.destroy(); }
        });
    }

    fn watch(&self, gpu: &Gpu, renderer: &Renderer) {
        if gpu.adapter.get_info().backend != wgpu::Backend::BrowserWebGpu { return; }
        let key = renderer.device_key();
        let proxy = self.proxy.clone();
        gpu.device.set_device_lost_callback(move |_, _| { let _ = proxy.send_event(Wake::DeviceLost(key)); });
    }

    fn recover(&self, event_loop: &ActiveEventLoop, window: &Window, r: &mut Running<S>, reason: &str) {
        let now = Instant::now();
        r.retries.retain(|&t| now.duration_since(t) < Duration::from_secs(300));
        r.recovery = Recovery::Acquiring(now);
        if r.retries.len() >= 3 {
            if r.context.is_none() && reload_with_webgl() { return; }
            error(reason, window.canvas().as_ref(), self.embedded);
            self.end(event_loop);
            return;
        }
        r.retries.push(now);
        let features = r.compositor.as_ref().map_or(wgpu::Features::empty(), |c| c.features());
        self.acquire(window.canvas().unwrap(), features, r.context.is_some());
    }

    fn end(&self, event_loop: &ActiveEventLoop) {
        self.shared.quitting.store(true, Ordering::Release);
        event_loop.exit();
    }
}

impl<S: 'static> ApplicationHandler<Wake> for Browser<S> {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() { return; }
        let app = self.app.as_ref().expect("app before canvas");
        let existing = match &app.canvas_id {
            Some(id) => {
                let Some(el) = web_sys::window().and_then(|w| w.document()).and_then(|d| d.get_element_by_id(id)) else {
                    error(&format!("canvas #{id} not found in document"), None, true);
                    self.end(event_loop);
                    return;
                };
                match el.dyn_into::<web_sys::HtmlCanvasElement>() {
                    Ok(canvas) => Some(canvas),
                    Err(_) => {
                        error(&format!("element #{id} is not a <canvas>"), None, true);
                        self.end(event_loop);
                        return;
                    }
                }
            }
            None => None,
        };
        self.owns_canvas = existing.is_none();
        self.embedded = app.web_inline();
        if let Some(canvas) = &existing { self.borrowed.canvas(canvas); }
        let mut attrs = Window::default_attributes().with_title(app.spec.title).with_prevent_default(false);
        attrs = match &existing {
            Some(c) => attrs.with_canvas(Some(c.clone())).with_append(false),
            None => attrs.with_append(true),
        };
        let window = match event_loop.create_window(attrs) {
            Ok(window) => Arc::new(window),
            Err(e) => { error(&e.to_string(), existing.as_ref(), self.embedded); self.end(event_loop); return; }
        };
        let canvas = window.canvas().expect("winit web canvas");
        if !canvas.has_attribute("tabindex") {
            let _ = canvas.set_attribute("tabindex", "0");
        }
        if self.embedded {
            let touch = if app.fit_content_height { "pan-y" } else { "none" };
            canvas.style().set_css_text(&format!(
                "display:block;width:100%;touch-action:{touch};outline:none;user-select:none;-webkit-user-select:none"
            ));
        } else {
            // No border/padding: winit's physical input and resize coordinates must match pixels.
            canvas.style().set_css_text("position:fixed;inset:0;width:100%;height:100%;display:block;touch-action:none;outline:none;user-select:none;-webkit-user-select:none");
            if let Some(document) = web_sys::window().and_then(|w| w.document()) {
                self.borrowed.viewport(&document);
                document.set_title(app.spec.title);
                if let Some(body) = document.body() {
                    let style = body.style();
                    for (name, value) in [("margin", "0"), ("overflow", "hidden"), ("overscroll-behavior", "none")] {
                        let _ = style.set_property(name, value);
                    }
                }
            }
        }
        let features = app.compositor.as_ref().map_or(wgpu::Features::empty(), |c| c.features());
        self.window = Some(window);
        self.acquire(canvas, features, false);
    }

    fn user_event(&mut self, event_loop: &ActiveEventLoop, event: Wake) {
        if self.shared.quitting.load(Ordering::Acquire) { self.end(event_loop); return; }
        let Some(window) = self.window.as_ref() else { return };
        if let Wake::DeviceLost(_) | Wake::ContextLost | Wake::ContextRestored = event {
            if let Some(r) = &mut *self.running.borrow_mut() {
                match event {
                    Wake::DeviceLost(key) if r.recovery == Recovery::Drawing && key == r.renderer.device_key() =>
                        self.recover(event_loop, window, r, "WebGPU device lost repeatedly"),
                    // Nothing can be drawn or made until the browser restores the context.
                    Wake::ContextLost if !matches!(r.recovery, Recovery::Lost(_)) => {
                        if let Some(Ok((gpu, _))) = self.pending.borrow_mut().take() { gpu.device.destroy(); }
                        self.pending = Rc::default();
                        r.recovery = Recovery::Lost(Instant::now());
                    }
                    Wake::ContextRestored if matches!(r.recovery, Recovery::Lost(_)) =>
                        self.recover(event_loop, window, r, "WebGL2 context lost repeatedly"),
                    _ => {}
                }
            }
            return;
        }
        if matches!(event, Wake::Ready) {
            let Some(result) = self.pending.borrow_mut().take() else { return };
            if let Some(r) = &mut *self.running.borrow_mut() {
                let (gpu, surface) = match result {
                    Ok(pair) => pair,
                    Err(e) => { self.recover(event_loop, window, r, &e); return; }
                };
                let mut renderer = Renderer::new(&gpu.device, r.renderer.format());
                renderer.set_srgb_blend(r.renderer.srgb_blend());
                self.watch(&gpu, &renderer);
                r.gpu.device.destroy();
                r.gpu = gpu;
                r.surface = surface;
                r.renderer = renderer;
                r.resize_surface(window, window.inner_size(), window.scale_factor() as f32);
                r.surface.configure(&r.gpu.device, &r.config);
                r.recovery = Recovery::Drawing;
                r.rt.text.atlas.invalidate();
                r.rt.images.invalidate();
                r.rt.invalidate();
                window.request_redraw();
                return;
            }
            let (gpu, surface) = match result {
                Ok(gpu) => gpu,
                Err(e) => {
                    if let Some(app) = &self.app { *app.shared.window_error.lock().unwrap() = Some(e.clone()); }
                    error(&e, window.canvas().as_ref(), self.embedded); self.end(event_loop); return;
                }
            };
            let mut app = self.app.take().expect("one canvas initialization");
            let compositor = app.compositor.take();
            let on_frame_drawn = app.on_frame_drawn.take();
            let (on_focus, modifier_keys, srgb_blend) = (app.on_focus, app.modifier_keys, app.srgb_blend);
            let transparent = app.window_options.transparent;
            let (font_smoothing, fit_height) = (app.font_smoothing, app.fit_content_height);
            let tab_visits_controls = app.tab_visits_controls;
            let playground = app.playground.take();
            let (spec, state, shared) = app.into_parts(None);
            let scale = window.scale_factor() as f32;
            let mut size = window.inner_size();
            if let Some(c) = window.canvas() {
                size = canvas_physical(&c, size, scale);
            }
            if size.width == 0 {
                if let Some(c) = window.canvas() {
                    let cw = c.client_width().max(1) as f32;
                    size.width = (cw * scale).round().max(1.0) as u32;
                } else {
                    size.width = (spec.size.0 * scale).round().max(1.0) as u32;
                }
            }
            if size.height == 0 {
                size.height = (spec.size.1 * scale).round().max(1.0) as u32;
            }
            let dark = web_sys::window().and_then(|w| w.match_media("(prefers-color-scheme: dark)").ok().flatten()).is_some_and(|q| q.matches());
            let proxy = self.proxy.clone();
            let wake: crate::Waker = Arc::new(move || { let _ = proxy.send_event(Wake::App); });
            let mut rt = crate::tooling::runtime_for(&spec, state, (size.width as f32 / scale, size.height as f32 / scale), Env::new(dark, scale), wake.clone());
            crate::playground::attach(&mut rt, playground, &spec, None, None, true);
            if fit_height {
                rt.fit_height = true;
                let w = (size.width as f32 / scale).max(1.0);
                rt.set_viewport((w, spec.size.1), scale);
                let h = rt.content_height();
                rt.set_viewport((w, h), scale);
                size.height = (h * scale).round().max(1.0) as u32;
                if let Some(canvas) = window.canvas() {
                    let _ = canvas.style().set_property("height", &format!("{h}px"));
                }
            }
            rt.on_focus = on_focus;
            rt.set_modifier_keys(modifier_keys);
            rt.set_tab_visits_controls(tab_visits_controls);
            rt.set_srgb_blend(srgb_blend);
            rt.set_font_smoothing(font_smoothing);
            rt.set_os_drag(false);
            let now = Instant::now();
            rt.wall_start = Some(now);
            rt.open_urls_natively = true;
            rt.record_events = false;
            rt.track_marks = compositor.is_some();
            let menus = crate::native_menu::Guard::attach(&shared, false);
            let shortcuts = crate::shortcuts::Guard::attach(&shared, wake.clone(), false, false);
            let mut clipboard = crate::clipboard::Client::default();
            clipboard.connect(wake);
            shared.visible.store(true, Ordering::Release);
            let max_dim = gpu.device.limits().max_texture_dimension_2d.max(1);
            let Some(mut config) = surface.get_default_config(&gpu.adapter, size.width.clamp(1, max_dim), size.height.clamp(1, max_dim)) else {
                error("WebGPU canvas has no supported configuration", window.canvas().as_ref(), self.embedded); self.end(event_loop); return;
            };
            config.present_mode = wgpu::PresentMode::Fifo;
            let caps = surface.get_capabilities(&gpu.adapter);
            // A transparent app composites over the page behind its canvas: premultiplied alpha,
            // cleared to transparent black.
            // WebGPU canvases always take "premultiplied" (wgpu lists only Opaque for them).
            let webgpu = gpu.adapter.get_info().backend == wgpu::Backend::BrowserWebGpu;
            if transparent && (webgpu || caps.alpha_modes.contains(&wgpu::CompositeAlphaMode::PreMultiplied)) {
                config.alpha_mode = wgpu::CompositeAlphaMode::PreMultiplied;
                rt.transparent = true;
            }
            config.usage |= caps.usages & wgpu::TextureUsages::COPY_SRC;
            let wanted = if srgb_blend { config.format.remove_srgb_suffix() } else { config.format.add_srgb_suffix() };
            // WebGL2 has no view formats, but its canvas takes either encoding directly. Any other
            // choice there would encode the blended colours twice and wash them out.
            if caps.formats.contains(&wanted) { config.format = wanted; } else { config.view_formats.push(wanted); }
            surface.configure(&gpu.device, &config);
            let mut renderer = Renderer::new(&gpu.device, wanted);
            renderer.set_srgb_blend(srgb_blend);
            self.watch(&gpu, &renderer);
            let context = (gpu.adapter.get_info().backend == wgpu::Backend::Gl)
                .then(|| ContextWatch::new(window.canvas().unwrap(), &self.proxy));
            let cursor = crate::cursor::os::OsCursor::new(event_loop);
            let input = input::Bridge::new(&window.canvas().unwrap(), Rc::downgrade(&self.running), window.clone(), self.embedded, fit_height);
            *self.running.borrow_mut() = Some(Running { gpu, surface, config, renderer, rt, shared, input, clipboard,
                recovery: Recovery::Drawing, retries: Vec::new(), context,
                clock: crate::frame::clock::FrameClock::new(now), compositor, suspended: false, embedded: self.embedded,
                cursor, _menus: menus, shortcuts, on_frame_drawn });
        }
        if let Some(r) = &mut *self.running.borrow_mut() {
            r.shortcuts.drain();
            r.clipboard.receive(&mut r.rt);
            let requests = r.shared.take();
            if requests.quit { self.end(event_loop); return; }
            if requests.window.as_ref().is_some_and(|r| !matches!(r, crate::app::WindowRequest::Open(_) | crate::app::WindowRequest::Show))
                || requests.position.is_some() || requests.place.is_some() || requests.minimize {
                web_sys::console::warn_1(&"Native window management is ignored on web.".into());
            }
            for (key, dx, dy) in requests.relay_wheel { r.accept_relay_wheel(key, dx, dy); }
            let had_updates = !requests.updates.is_empty();
            for update in requests.updates { r.rt.update_if(update); }
            if !had_updates { r.rt.invalidate(); }
            window.request_redraw();
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _: WindowId, event: WindowEvent) {
        if matches!(event, WindowEvent::Focused(_)) { return; }
        let mut running = self.running.borrow_mut();
        let (Some(window), Some(r)) = (&self.window, &mut *running) else { return };
        let _input = crate::input::time::arrived(&event);
        if r.window_input(&event, window) { window.request_redraw(); return; }
        match event {
            WindowEvent::Resized(size) => {
                r.resize_surface(window, size, window.scale_factor() as f32);
                window.request_redraw();
            }
            WindowEvent::ScaleFactorChanged { scale_factor, .. } => {
                r.resize_surface(window, window.inner_size(), scale_factor as f32);
                window.request_redraw();
            }
            WindowEvent::ThemeChanged(theme) => { r.rt.set_system_dark(theme == winit::window::Theme::Dark); window.request_redraw(); }
            WindowEvent::RedrawRequested if !r.suspended && r.recovery == Recovery::Drawing => {
                r.apply_relay_wheel();
                let now = Instant::now();
                let (animating, dt) = r.clock.advance(&mut r.rt, now, r.compositor.as_ref().is_some_and(|c| c.animating()));
                r.apply_frame_requests(window);
                r.clipboard.flush(&mut r.rt);
                if r.rt.popup_menu().is_some() {
                    web_sys::console::warn_1(&"Native popup menus are unsupported on web.".into());
                    r.rt.cancel_popups();
                }
                r.rt.refuse_file_dialog("native file dialogs are unsupported on web");
                r.sync_input(false);
                r.cursor.apply(window, r.rt.cursor(), r.rt.pointer().is_some());
                if !r.rt.surfaces.is_empty() {
                    error("native video surfaces are unsupported on web", window.canvas().as_ref(), r.embedded); self.end(event_loop); return;
                }
                if r.gpu.adapter.get_info().backend != wgpu::Backend::Gl && r.renderer.srgb_blend() != r.rt.srgb_blend() {
                    let format = if r.rt.srgb_blend() { r.config.format.remove_srgb_suffix() } else { r.config.format.add_srgb_suffix() };
                    if format != r.config.format && !r.config.view_formats.contains(&format) {
                        r.config.view_formats.push(format);
                        r.surface.configure(&r.gpu.device, &r.config);
                    }
                    crate::window::rebuild_renderer(&r.gpu.device, &mut r.renderer, format, &mut r.rt);
                }
                let frame = match r.surface.get_current_texture() {
                    wgpu::CurrentSurfaceTexture::Success(frame) | wgpu::CurrentSurfaceTexture::Suboptimal(frame) => frame,
                    _ => { self.recover(event_loop, window, r, "WebGPU canvas acquisition failed"); return; }
                };
                let target = frame.texture.create_view(&wgpu::TextureViewDescriptor {
                    format: Some(r.renderer.format()), ..Default::default()
                });
                r.renderer.upload_images(&r.gpu.device, &r.gpu.queue, &mut r.rt.images);
                let mut encoder = r.gpu.device.create_command_encoder(&Default::default());
                if let Some(compositor) = &mut r.compositor {
                    compositor.render(&mut crate::Frame { device: &r.gpu.device, queue: &r.gpu.queue, encoder: &mut encoder,
                        target: &target, format: r.renderer.format(), size: (r.config.width, r.config.height), dt,
                        update_ms: now.elapsed().as_secs_f64() * 1000.0, rt: &mut r.rt, ui: &mut r.renderer });
                } else {
                    r.renderer.prepare(&r.gpu.device, &r.gpu.queue, &mut r.rt.core.text.atlas, &r.rt.core.instances, (r.config.width, r.config.height));
                    r.renderer.draw(&mut encoder, &target, r.rt.clear_color());
                }
                r.renderer.submit(&r.gpu.queue, encoder);
                window.pre_present_notify();
                r.gpu.queue.present(frame);
                r.rt.native_geometry_valid = true;
                r.reconcile_native(window);
                if let Some(on_frame_drawn) = &mut r.on_frame_drawn {
                    on_frame_drawn(&r.rt);
                }
                if r.rt.shell_request.take().is_some() { self.end(event_loop); return; }
                if animating || r.rt.has_pending_input() || r.rt.live_pending() || r.compositor.as_ref().is_some_and(|c| c.animating()) || r.mirror_unsettled() {
                    window.request_redraw();
                }
            }
            _ => {}
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        crate::cursor::os::make_pending(event_loop);
        let Ok(running) = self.running.try_borrow() else { return };
        let Some(r) = &*running else { return };
        if let Recovery::Lost(since) | Recovery::Acquiring(since) = r.recovery {
            let deadline = since + Duration::from_secs(30);
            if Instant::now() < deadline {
                event_loop.set_control_flow(ControlFlow::WaitUntil(deadline));
            } else {
                error("Graphics could not restart. Reload the page to try again.", self.window.as_ref().and_then(|w| w.canvas()).as_ref(), self.embedded);
                self.end(event_loop);
            }
            return;
        }
        event_loop.set_control_flow(match r.rt.wake_deadline() {
            Some(deadline) if deadline <= r.rt.wall_start.unwrap().elapsed().as_secs_f64() => {
                if let Some(window) = &self.window { window.request_redraw(); }
                ControlFlow::Wait
            }
            Some(deadline) => ControlFlow::WaitUntil(r.rt.wall_start.unwrap() + Duration::from_secs_f64(deadline.max(0.0))),
            None => ControlFlow::Wait,
        });
    }

    fn new_events(&mut self, _: &ActiveEventLoop, cause: winit::event::StartCause) {
        if matches!(cause, winit::event::StartCause::ResumeTimeReached { .. }) {
            if let Some(window) = &self.window { window.request_redraw(); }
        }
    }

    fn exiting(&mut self, _: &ActiveEventLoop) {
        self.shared.quitting.store(true, Ordering::Release);
        let running = self.running.borrow_mut().take();
        if let Some(r) = running { r.close(); }
        if let Some(Ok((gpu, _))) = self.pending.borrow_mut().take() { gpu.device.destroy(); }
        if let Some(window) = self.window.take() && self.owns_canvas && let Some(canvas) = window.canvas() { canvas.remove(); }
        std::mem::take(&mut self.borrowed).give_back();
        INSETS.set([0.0; 4]);
        page::vacate();
    }
}
