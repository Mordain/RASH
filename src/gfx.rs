//! `rash.gfx`: a minimal binding to a raylib shared library loaded on first use.

use libloading::Library;
use mlua::{Error, Function, Lua, Table};
use std::cell::Cell;
use std::ffi::{c_char, c_int, CString};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};

#[repr(C)]
#[derive(Clone, Copy)]
struct Color {
    r: u8,
    g: u8,
    b: u8,
    a: u8,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Vector3 {
    x: f32,
    y: f32,
    z: f32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Camera3D {
    position: Vector3,
    target: Vector3,
    up: Vector3,
    fovy: f32,
    projection: c_int,
}

#[repr(C)]
struct Vector2 {
    x: f32,
    y: f32,
}

#[repr(C)]
struct Image {
    data: *const u8,
    width: c_int,
    height: c_int,
    mipmaps: c_int,
    format: c_int,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Texture {
    id: u32,
    width: c_int,
    height: c_int,
    mipmaps: c_int,
    format: c_int,
}

macro_rules! raylib {
    ($($field:ident = $symbol:ident: fn($($arg:ty),*) $(-> $ret:ty)?;)*) => {
        struct Raylib {
            $($field: unsafe extern "C" fn($($arg),*) $(-> $ret)?,)*
            _library: Library,
        }

        impl Raylib {
            unsafe fn bind(library: Library) -> Result<Self, libloading::Error> {
                Ok(Self {
                    $($field: *library.get(concat!(stringify!($symbol), "\0").as_bytes())?,)*
                    _library: library,
                })
            }
        }
    };
}

raylib! {
    set_trace_log_level = SetTraceLogLevel: fn(c_int);
    init_window = InitWindow: fn(c_int, c_int, *const c_char);
    is_window_ready = IsWindowReady: fn() -> bool;
    close_window = CloseWindow: fn();
    window_should_close = WindowShouldClose: fn() -> bool;
    set_target_fps = SetTargetFPS: fn(c_int);
    frame_time = GetFrameTime: fn() -> f32;
    begin_drawing = BeginDrawing: fn();
    end_drawing = EndDrawing: fn();
    clear_background = ClearBackground: fn(Color);
    begin_mode_3d = BeginMode3D: fn(Camera3D);
    end_mode_3d = EndMode3D: fn();
    push_matrix = rlPushMatrix: fn();
    pop_matrix = rlPopMatrix: fn();
    translate = rlTranslatef: fn(f32, f32, f32);
    rotate = rlRotatef: fn(f32, f32, f32, f32);
    triangle_3d = DrawTriangle3D: fn(Vector3, Vector3, Vector3, Color);
    cube_wires = DrawCubeWires: fn(Vector3, f32, f32, f32, Color);
    draw_text = DrawText: fn(*const c_char, c_int, c_int, c_int, Color);
    load_texture = LoadTextureFromImage: fn(Image) -> Texture;
    update_texture = UpdateTexture: fn(Texture, *const u8);
    unload_texture = UnloadTexture: fn(Texture);
    draw_texture = DrawTextureEx: fn(Texture, Vector2, f32, f32, Color);
    flush_batch = rlDrawRenderBatchActive: fn();
    mouse_x = GetMouseX: fn() -> c_int;
    mouse_y = GetMouseY: fn() -> c_int;
    mouse_wheel = GetMouseWheelMove: fn() -> f32;
    mouse_pressed = IsMouseButtonPressed: fn(c_int) -> bool;
    key_pressed = IsKeyPressed: fn(c_int) -> bool;
}

static RAYLIB: OnceLock<Raylib> = OnceLock::new();

/// The current directory is deliberately not searched on Windows, so running
/// a script cannot pick up a DLL planted alongside unrelated files.
fn library_path() -> Result<PathBuf, String> {
    if let Some(path) = std::env::var_os("RASH_RAYLIB") {
        return Ok(path.into());
    }
    let name = libloading::library_filename("raylib");
    let executable_dir = std::env::current_exe()
        .ok()
        .and_then(|path| path.parent().map(PathBuf::from));
    let search_path = std::env::var_os("PATH").unwrap_or_default();
    let found = executable_dir
        .into_iter()
        .chain(std::env::split_paths(&search_path))
        .filter(|directory| directory.is_absolute())
        .map(|directory| directory.join(&name))
        .find(|path| path.is_file());
    match found {
        Some(path) => Ok(path),
        None if cfg!(windows) => Err(
            "raylib.dll not found: put it next to the rash executable or on PATH, \
             or set RASH_RAYLIB to its full path"
                .into(),
        ),
        None => Ok(name.into()),
    }
}

fn load() -> mlua::Result<&'static Raylib> {
    if let Some(raylib) = RAYLIB.get() {
        return Ok(raylib);
    }
    let path = library_path().map_err(Error::RuntimeError)?;
    // Loading runs the library's initializers; the signatures above match raylib 5.
    let raylib = unsafe { Library::new(&path).and_then(|library| Raylib::bind(library)) }
        .map_err(|error| Error::RuntimeError(format!("cannot load {}: {error}", path.display())))?;
    Ok(RAYLIB.get_or_init(|| raylib))
}

/// Closes the window however `run` is left, including script errors.
struct Window<'a> {
    raylib: &'static Raylib,
    state: &'a State,
}

impl Drop for Window<'_> {
    fn drop(&mut self) {
        // Textures belong to the window's graphics context.
        if let Some(texture) = self.state.texture.take() {
            unsafe { (self.raylib.unload_texture)(texture) };
        }
        unsafe { (self.raylib.close_window)() };
        self.state.open.set(false);
    }
}

#[derive(Default)]
struct State {
    open: Cell<bool>,
    drawing: Cell<bool>,
    texture: Cell<Option<Texture>>,
}

impl State {
    fn window(&self) -> mlua::Result<&'static Raylib> {
        match RAYLIB.get() {
            Some(raylib) if self.open.get() => Ok(raylib),
            _ => Err(Error::RuntimeError(
                "rash.gfx input functions need a window opened by gfx.run".into(),
            )),
        }
    }

    fn drawing(&self) -> mlua::Result<&'static Raylib> {
        match RAYLIB.get() {
            Some(raylib) if self.drawing.get() => Ok(raylib),
            _ => Err(Error::RuntimeError(
                "rash.gfx drawing functions can only be used inside draw()".into(),
            )),
        }
    }
}

fn color([r, g, b]: [u8; 3]) -> Color {
    Color { r, g, b, a: 255 }
}

fn vector([x, y, z]: [f32; 3]) -> Vector3 {
    Vector3 { x, y, z }
}

fn run(state: &State, options: Table, interrupt: Option<&AtomicBool>) -> mlua::Result<()> {
    let width: Option<c_int> = options.get("width")?;
    let height: Option<c_int> = options.get("height")?;
    let title: Option<String> = options.get("title")?;
    let fps: Option<c_int> = options.get("fps")?;
    let update: Option<Function> = options.get("update")?;
    let draw: Function = options.get("draw")?;
    let title = CString::new(title.as_deref().unwrap_or("RASH")).map_err(Error::external)?;
    let (width, height) = (width.unwrap_or(800), height.unwrap_or(600));
    if width <= 0 || height <= 0 {
        return Err(Error::RuntimeError("window size must be positive".into()));
    }
    if state.open.get() {
        return Err(Error::RuntimeError(
            "rash.gfx.run is already running".into(),
        ));
    }

    let raylib = load()?;
    unsafe {
        (raylib.set_trace_log_level)(4); // LOG_WARNING
        (raylib.init_window)(width, height, title.as_ptr());
        if !(raylib.is_window_ready)() {
            return Err(Error::RuntimeError("cannot open a window".into()));
        }
    }
    state.open.set(true);
    let _window = Window { raylib, state };
    unsafe { (raylib.set_target_fps)(fps.unwrap_or(60)) };

    while !unsafe { (raylib.window_should_close)() } {
        if interrupt.is_some_and(|flag| flag.load(Ordering::SeqCst)) {
            return Err(Error::RuntimeError("interrupted".into()));
        }
        if let Some(update) = &update {
            update.call::<()>(unsafe { (raylib.frame_time)() })?;
        }
        unsafe { (raylib.begin_drawing)() };
        state.drawing.set(true);
        let result = draw.call::<()>(());
        state.drawing.set(false);
        unsafe { (raylib.end_drawing)() };
        result?;
    }
    Ok(())
}

fn cube(raylib: &Raylib, options: Table) -> mlua::Result<()> {
    let size: f32 = options.get::<Option<f32>>("size")?.unwrap_or(2.0);
    let position: [f32; 3] = options
        .get::<Option<[f32; 3]>>("position")?
        .unwrap_or_default();
    let rotation: [f32; 3] = options
        .get::<Option<[f32; 3]>>("rotation")?
        .unwrap_or_default();
    let fill: [u8; 3] = options
        .get::<Option<[u8; 3]>>("color")?
        .unwrap_or([200, 200, 200]);
    let faces: [[u8; 3]; 6] = options
        .get::<Option<[[u8; 3]; 6]>>("faces")?
        .unwrap_or([fill; 6]);
    let edges: Option<[u8; 3]> = options.get("edges")?;

    let half = size / 2.0;
    let corner = |index: usize| {
        let side = |bit: usize| if index & bit == 0 { -half } else { half };
        vector([side(1), side(2), side(4)])
    };
    // Front, back, left, right, top, bottom; counter-clockwise seen from outside.
    const FACES: [[usize; 4]; 6] = [
        [4, 5, 7, 6],
        [1, 0, 2, 3],
        [0, 4, 6, 2],
        [5, 1, 3, 7],
        [6, 7, 3, 2],
        [0, 1, 5, 4],
    ];
    let camera = Camera3D {
        position: vector([0.0, 2.0, 6.0]),
        target: vector([0.0, 0.0, 0.0]),
        up: vector([0.0, 1.0, 0.0]),
        fovy: 45.0,
        projection: 0, // CAMERA_PERSPECTIVE
    };

    unsafe {
        (raylib.begin_mode_3d)(camera);
        (raylib.push_matrix)();
        (raylib.translate)(position[0], position[1], position[2]);
        (raylib.rotate)(rotation[0], 1.0, 0.0, 0.0);
        (raylib.rotate)(rotation[1], 0.0, 1.0, 0.0);
        (raylib.rotate)(rotation[2], 0.0, 0.0, 1.0);
        for ([a, b, c, d], face) in FACES.into_iter().zip(faces) {
            (raylib.triangle_3d)(corner(a), corner(b), corner(c), color(face));
            (raylib.triangle_3d)(corner(a), corner(c), corner(d), color(face));
        }
        if let Some(edges) = edges {
            (raylib.cube_wires)(vector([0.0; 3]), size, size, size, color(edges));
        }
        (raylib.pop_matrix)();
        (raylib.end_mode_3d)();
    }
    Ok(())
}

fn image(
    state: &State,
    pixels: &[u8],
    width: c_int,
    height: c_int,
    position: Vector2,
    scale: f32,
) -> mlua::Result<()> {
    let raylib = state.drawing()?;
    let expected = usize::try_from(width)
        .ok()
        .zip(usize::try_from(height).ok())
        .and_then(|(width, height)| width.checked_mul(height)?.checked_mul(3));
    if width <= 0 || height <= 0 || expected != Some(pixels.len()) {
        return Err(Error::RuntimeError(
            "gfx.image needs width * height * 3 bytes of RGB pixels".into(),
        ));
    }

    // Draw anything queued that still refers to the previous pixels.
    unsafe { (raylib.flush_batch)() };
    let texture = match state.texture.get() {
        Some(texture) if texture.width == width && texture.height == height => {
            unsafe { (raylib.update_texture)(texture, pixels.as_ptr()) };
            texture
        }
        previous => {
            if let Some(texture) = previous {
                unsafe { (raylib.unload_texture)(texture) };
                state.texture.set(None);
            }
            let texture = unsafe {
                (raylib.load_texture)(Image {
                    data: pixels.as_ptr(),
                    width,
                    height,
                    mipmaps: 1,
                    format: 4, // PIXELFORMAT_UNCOMPRESSED_R8G8B8
                })
            };
            if texture.id == 0 {
                return Err(Error::RuntimeError("cannot create an image texture".into()));
            }
            state.texture.set(Some(texture));
            texture
        }
    };
    unsafe { (raylib.draw_texture)(texture, position, 0.0, scale, color([255; 3])) };
    Ok(())
}

fn key_code(name: &str) -> mlua::Result<c_int> {
    Ok(match name.to_ascii_lowercase().as_str() {
        "space" => 32,
        "enter" => 257,
        "right" => 262,
        "left" => 263,
        "down" => 264,
        "up" => 265,
        key => match key.as_bytes() {
            [byte] if byte.is_ascii_alphanumeric() => c_int::from(byte.to_ascii_uppercase()),
            _ => return Err(Error::RuntimeError(format!("unknown key: {name}"))),
        },
    })
}

fn add_input(lua: &Lua, gfx: &Table, state: &Rc<State>) -> mlua::Result<()> {
    let mouse_state = Rc::clone(state);
    gfx.set(
        "mouse",
        lua.create_function(move |_, ()| {
            let raylib = mouse_state.window()?;
            Ok(unsafe { ((raylib.mouse_x)(), (raylib.mouse_y)()) })
        })?,
    )?;
    let wheel_state = Rc::clone(state);
    gfx.set(
        "wheel",
        lua.create_function(move |_, ()| {
            let raylib = wheel_state.window()?;
            Ok(unsafe { (raylib.mouse_wheel)() })
        })?,
    )?;
    let button_state = Rc::clone(state);
    gfx.set(
        "mouse_pressed",
        lua.create_function(move |_, button: String| {
            let raylib = button_state.window()?;
            let button = match button.as_str() {
                "left" => 0,
                "right" => 1,
                "middle" => 2,
                _ => return Err(Error::RuntimeError(format!("unknown button: {button}"))),
            };
            Ok(unsafe { (raylib.mouse_pressed)(button) })
        })?,
    )?;
    let key_state = Rc::clone(state);
    gfx.set(
        "key_pressed",
        lua.create_function(move |_, name: String| {
            let raylib = key_state.window()?;
            let key = key_code(&name)?;
            Ok(unsafe { (raylib.key_pressed)(key) })
        })?,
    )?;
    Ok(())
}

pub fn create(lua: &Lua, interrupt: Option<Arc<AtomicBool>>) -> mlua::Result<Table> {
    let state = Rc::new(State::default());
    let gfx = lua.create_table()?;

    let run_state = Rc::clone(&state);
    gfx.set(
        "run",
        lua.create_function(move |_, options: Table| {
            run(&run_state, options, interrupt.as_deref())
        })?,
    )?;
    let clear_state = Rc::clone(&state);
    gfx.set(
        "clear",
        lua.create_function(move |_, (r, g, b): (u8, u8, u8)| {
            let raylib = clear_state.drawing()?;
            unsafe { (raylib.clear_background)(color([r, g, b])) };
            Ok(())
        })?,
    )?;
    let cube_state = Rc::clone(&state);
    gfx.set(
        "cube",
        lua.create_function(move |_, options: Table| cube(cube_state.drawing()?, options))?,
    )?;
    add_input(lua, &gfx, &state)?;
    let image_state = Rc::clone(&state);
    gfx.set(
        "image",
        lua.create_function(
            move |_,
                  (pixels, width, height, x, y, scale): (
                mlua::String,
                c_int,
                c_int,
                Option<f32>,
                Option<f32>,
                Option<f32>,
            )| {
                let position = Vector2 {
                    x: x.unwrap_or(0.0),
                    y: y.unwrap_or(0.0),
                };
                image(
                    &image_state,
                    &pixels.as_bytes(),
                    width,
                    height,
                    position,
                    scale.unwrap_or(1.0),
                )
            },
        )?,
    )?;
    gfx.set(
        "text",
        lua.create_function(
            move |_, (text, x, y, size, r, g, b): (String, c_int, c_int, c_int, u8, u8, u8)| {
                let raylib = state.drawing()?;
                let text = CString::new(text).map_err(Error::external)?;
                unsafe { (raylib.draw_text)(text.as_ptr(), x, y, size, color([r, g, b])) };
                Ok(())
            },
        )?,
    )?;
    Ok(gfx)
}
