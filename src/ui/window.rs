//! The window: a layer above everything else, also above fullscreen games.

use std::fs::File;
use std::os::fd::{AsFd, FromRawFd};
use std::time::Duration;

use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::{
    wl_buffer::{self, WlBuffer},
    wl_callback::{self, WlCallback},
    wl_compositor::WlCompositor,
    wl_keyboard::{self, WlKeyboard},
    wl_registry::{self, WlRegistry},
    wl_seat::{self, WlSeat},
    wl_shm::{Format, WlShm},
    wl_shm_pool::WlShmPool,
    wl_surface::WlSurface,
};
use wayland_client::{Connection, Dispatch, EventQueue, QueueHandle, WEnum, delegate_noop};
use wayland_protocols::wp::fractional_scale::v1::client::{
    wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1,
    wp_fractional_scale_v1::{self, WpFractionalScaleV1},
};
use wayland_protocols::wp::viewporter::client::{
    wp_viewport::WpViewport, wp_viewporter::WpViewporter,
};
use wayland_protocols_wlr::layer_shell::v1::client::{
    zwlr_layer_shell_v1::{Layer, ZwlrLayerShellV1},
    zwlr_layer_surface_v1::{self, KeyboardInteractivity, ZwlrLayerSurfaceV1},
};

use super::draw::{HEIGHT, Painter, WIDTH, size};
use crate::error::Result;
use crate::kill::Ending;
use crate::load::Sample;

/// Monitors with a larger scale get an enlarged picture.
const MAX_SCALE: f64 = 2.0;
const BUFFERS: usize = 2;

struct Shown {
    surface: WlSurface,
    layer: ZwlrLayerSurfaceV1,
    viewport: WpViewport,
    fractional: WpFractionalScaleV1,
    /// The compositor has said that it may be drawn.
    ready: bool,
}

pub struct Window {
    compositor: WlCompositor,
    shell: ZwlrLayerShellV1,
    viewporter: WpViewporter,
    scales: WpFractionalScaleManagerV1,
    pool: WlShmPool,
    /// Room for all buffers at the largest scale, so that opening needs no memory.
    memory: &'static mut [u8],
    /// Buffers that the compositor still reads from.
    taken: [bool; BUFFERS],
    painter: Painter,
    shown: Option<Shown>,
    /// Of the monitor it was last on.
    scale: f64,
    /// The picture is out of date.
    pub stale: bool,
    /// When the picture reached the screen, for `--time`.
    pub presented: bool,
    /// Pressed since the last look.
    pub keys: Vec<u32>,
    handle: QueueHandle<Window>,
}

const fn buffer_size() -> usize {
    (WIDTH * HEIGHT) as usize * 4 * (MAX_SCALE * MAX_SCALE) as usize
}

impl Window {
    pub fn new(connection: &Connection) -> Result<(Self, EventQueue<Self>)> {
        let (globals, queue) = registry_queue_init::<Self>(connection)?;
        let handle = queue.handle();
        let shm: WlShm = globals.bind(&handle, 1..=1, ())?;
        let _: WlSeat = globals.bind(&handle, 1..=5, ())?;

        let length = buffer_size() * BUFFERS;
        let (file, memory) = shared_memory(length)?;
        let window = Self {
            compositor: globals.bind(&handle, 4..=6, ())?,
            shell: globals.bind(&handle, 1..=4, ())?,
            viewporter: globals.bind(&handle, 1..=1, ())?,
            scales: globals.bind(&handle, 1..=1, ())?,
            pool: shm.create_pool(file.as_fd(), length as i32, &handle, ()),
            memory,
            taken: [false; BUFFERS],
            painter: Painter::new(),
            shown: None,
            scale: MAX_SCALE,
            stale: false,
            presented: false,
            keys: Vec::with_capacity(16),
            handle,
        };
        Ok((window, queue))
    }

    /// Draws once without showing it, so that nothing has to be loaded later.
    pub fn rehearse(&mut self, sample: Option<&Sample>) {
        for buffer in self.memory.as_chunks_mut::<{ buffer_size() }>().0 {
            self.painter
                .paint(buffer, MAX_SCALE, sample, &Ending::default(), None);
        }
    }

    pub fn is_open(&self) -> bool {
        self.shown.is_some()
    }

    /// A new surface each time, as compositors pick the monitor in use only for a new one.
    pub fn open(&mut self) {
        let handle = &self.handle;
        let surface = self.compositor.create_surface(handle, ());
        let layer = self.shell.get_layer_surface(
            &surface,
            None,
            Layer::Overlay,
            "task-window".into(),
            handle,
            (),
        );
        layer.set_size(WIDTH, HEIGHT);
        layer.set_keyboard_interactivity(KeyboardInteractivity::Exclusive);
        layer.set_exclusive_zone(-1);
        let viewport = self.viewporter.get_viewport(&surface, handle, ());
        viewport.set_destination(WIDTH as i32, HEIGHT as i32);
        let fractional = self.scales.get_fractional_scale(&surface, handle, ());
        surface.commit();
        self.shown = Some(Shown {
            surface,
            layer,
            viewport,
            fractional,
            ready: false,
        });
        self.stale = true;
    }

    pub fn close(&mut self) {
        self.keys.clear();
        if let Some(shown) = self.shown.take() {
            shown.fractional.destroy();
            shown.viewport.destroy();
            shown.layer.destroy();
            shown.surface.destroy();
        }
    }

    pub fn draw(&mut self, sample: Option<&Sample>, ending: &Ending, age: Option<Duration>) {
        let Some(shown) = self
            .shown
            .as_ref()
            .filter(|shown| shown.ready && self.stale)
        else {
            return;
        };
        // Drawn as soon as the compositor gives one back.
        let Some(slot) = self.taken.iter().position(|taken| !taken) else {
            return;
        };
        let (width, height) = size(self.scale);
        let start = slot * buffer_size();
        let pixels = &mut self.memory[start..start + (width * height * 4) as usize];
        self.painter.paint(pixels, self.scale, sample, ending, age);

        let (width, height) = (width as i32, height as i32);
        let buffer = self.pool.create_buffer(
            start as i32,
            width,
            height,
            width * 4,
            Format::Argb8888,
            &self.handle,
            slot,
        );
        self.taken[slot] = true;
        shown.surface.attach(Some(&buffer), 0, 0);
        shown.surface.damage_buffer(0, 0, width, height);
        shown.surface.frame(&self.handle, ());
        shown.surface.commit();
        self.stale = false;
    }
}

/// Memory that the compositor can read too.
#[allow(unsafe_code)]
fn shared_memory(length: usize) -> std::io::Result<(File, &'static mut [u8])> {
    // SAFETY: the file descriptor is new and checked, the mapping is never removed, and this
    // is the only reference to it. The compositor only reads.
    unsafe {
        let descriptor = libc::memfd_create(c"task-window".as_ptr(), libc::MFD_CLOEXEC);
        if descriptor < 0 {
            return Err(std::io::Error::last_os_error());
        }
        let file = File::from_raw_fd(descriptor);
        file.set_len(length as u64)?;
        let access = libc::PROT_READ | libc::PROT_WRITE;
        let start = libc::mmap(
            std::ptr::null_mut(),
            length,
            access,
            libc::MAP_SHARED,
            descriptor,
            0,
        );
        if start == libc::MAP_FAILED {
            return Err(std::io::Error::last_os_error());
        }
        Ok((file, std::slice::from_raw_parts_mut(start.cast(), length)))
    }
}

impl Dispatch<ZwlrLayerSurfaceV1, ()> for Window {
    fn event(
        window: &mut Self,
        layer: &ZwlrLayerSurfaceV1,
        event: zwlr_layer_surface_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        // An event can still arrive for a window that was just closed.
        if window
            .shown
            .as_ref()
            .is_none_or(|shown| shown.layer != *layer)
        {
            return;
        }
        match event {
            zwlr_layer_surface_v1::Event::Configure { serial, .. } => {
                layer.ack_configure(serial);
                if let Some(shown) = &mut window.shown {
                    shown.ready = true;
                }
                window.stale = true;
            }
            // For example when its monitor is unplugged.
            zwlr_layer_surface_v1::Event::Closed => window.close(),
            _ => {}
        }
    }
}

impl Dispatch<WpFractionalScaleV1, ()> for Window {
    fn event(
        window: &mut Self,
        _: &WpFractionalScaleV1,
        event: wp_fractional_scale_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wp_fractional_scale_v1::Event::PreferredScale { scale } = event {
            let scale = (f64::from(scale) / 120.0).clamp(0.5, MAX_SCALE);
            window.stale |= scale != window.scale;
            window.scale = scale;
        }
    }
}

impl Dispatch<WlBuffer, usize> for Window {
    fn event(
        window: &mut Self,
        buffer: &WlBuffer,
        event: wl_buffer::Event,
        slot: &usize,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_buffer::Event::Release = event {
            window.taken[*slot] = false;
            buffer.destroy();
        }
    }
}

impl Dispatch<WlCallback, ()> for Window {
    fn event(
        window: &mut Self,
        _: &WlCallback,
        event: wl_callback::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        window.presented |= matches!(event, wl_callback::Event::Done { .. });
    }
}

impl Dispatch<WlSeat, ()> for Window {
    fn event(
        _: &mut Self,
        seat: &WlSeat,
        event: wl_seat::Event,
        _: &(),
        _: &Connection,
        handle: &QueueHandle<Self>,
    ) {
        if let wl_seat::Event::Capabilities {
            capabilities: WEnum::Value(found),
        } = event
            && found.contains(wl_seat::Capability::Keyboard)
        {
            seat.get_keyboard(handle, ());
        }
    }
}

impl Dispatch<WlKeyboard, ()> for Window {
    fn event(
        window: &mut Self,
        _: &WlKeyboard,
        event: wl_keyboard::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_keyboard::Event::Key {
            key,
            state: WEnum::Value(state),
            ..
        } = event
            && state == wl_keyboard::KeyState::Pressed
            && window.is_open()
        {
            window.keys.push(key);
        }
    }
}

impl Dispatch<WlRegistry, GlobalListContents> for Window {
    fn event(
        _: &mut Self,
        _: &WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

delegate_noop!(Window: ignore WlCompositor);
delegate_noop!(Window: ignore WlShm);
delegate_noop!(Window: ignore WlShmPool);
delegate_noop!(Window: ignore WlSurface);
delegate_noop!(Window: ignore ZwlrLayerShellV1);
delegate_noop!(Window: ignore WpViewporter);
delegate_noop!(Window: ignore WpViewport);
delegate_noop!(Window: ignore WpFractionalScaleManagerV1);
