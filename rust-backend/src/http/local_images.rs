use axum::{
    body::Bytes,
    extract::{FromRequest, Multipart, Request},
};
use serde::Deserialize;
use std::{
    collections::HashMap,
    io,
    path::{Path, PathBuf},
    sync::Arc,
};

use super::{form::Form, local_storage::LocalStorage};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FileSettings {
    #[serde(alias = "local_avatars_root")]
    local_root: PathBuf,
    max_file_bytes: usize,
}

pub struct Config {
    pub(super) storage: Arc<LocalStorage>,
    pub(super) max_file_bytes: usize,
}

impl Config {
    pub fn from_file(path: &Path) -> io::Result<Self> {
        let input: FileSettings = serde_json::from_slice(&std::fs::read(path)?)?;
        input
            .max_file_bytes
            .checked_add(64 * 1024)
            .filter(|_| input.max_file_bytes > 0)
            .ok_or_else(|| io::Error::other("Invalid maximum image upload size"))?;
        if !available() {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "Local image uploads need libvips 42",
            ));
        }
        Ok(Self {
            storage: Arc::new(LocalStorage::open(&input.local_root)?),
            max_file_bytes: input.max_file_bytes,
        })
    }

    pub(super) fn body_limit(&self) -> usize {
        self.max_file_bytes + 64 * 1024
    }
}

pub(super) async fn read_png(
    request: Request,
    max_bytes: usize,
    extra_fields: &[&str],
) -> Option<(Bytes, Form)> {
    let query = request.uri().query().map(str::to_owned);
    let mut multipart = Multipart::from_request(request, &()).await.ok()?;
    let mut fields = HashMap::new();
    let mut data = None;
    while let Some(field) = multipart.next_field().await.ok()? {
        if field.headers().contains_key("content-transfer-encoding") {
            return None;
        }
        if field.file_name().is_some() {
            if data.is_some() || field.content_type()? != "image/png" {
                return None;
            }
            let value = field.bytes().await.ok()?;
            if value.len() > max_bytes {
                return None;
            }
            data = Some(value);
        } else {
            let name = field.name()?.to_owned();
            if fields.contains_key(&name)
                || !(matches!(name.as_str(), "client" | "csrfmiddlewaretoken")
                    || extra_fields.contains(&name.as_str()))
            {
                return None;
            }
            let value = field.text().await.ok()?;
            if value.len() > 4096 {
                return None;
            }
            fields.insert(name, value);
        }
    }
    Some((
        data?,
        Form::from_multipart_fields(query.as_deref(), fields).ok()?,
    ))
}

#[derive(Clone, Copy)]
pub(super) enum Shape {
    Square(i32),
    FitDown { width: i32, height: i32 },
}

#[derive(Clone, Copy)]
pub(super) enum AttachmentImage {
    Png,
    Jpeg,
}

// Render local PNG avatars with the same libvips operations as Django.
#[cfg(unix)]
mod linux {
    use super::{AttachmentImage, Shape};
    use std::{
        ffi::{c_char, c_int, c_void},
        ptr,
        sync::OnceLock,
    };

    const MAX_PIXELS: u64 = 90_000_000;
    type NewImage = unsafe extern "C" fn(*const c_void, usize, *const c_char, ...) -> *mut c_void;
    type LoadImage = unsafe extern "C" fn(*const c_void, usize, *mut *mut c_void, ...) -> c_int;
    type Thumbnail =
        unsafe extern "C" fn(*const c_void, usize, *mut *mut c_void, c_int, ...) -> c_int;
    type SavePng = unsafe extern "C" fn(*mut c_void, *mut *mut c_void, *mut usize, ...) -> c_int;

    struct Vips {
        new_image: NewImage,
        load_png: LoadImage,
        load_jpeg: LoadImage,
        thumbnail: Thumbnail,
        save_png: SavePng,
        width: unsafe extern "C" fn(*const c_void) -> c_int,
        height: unsafe extern "C" fn(*const c_void) -> c_int,
        pages: unsafe extern "C" fn(*const c_void) -> c_int,
        field_type: unsafe extern "C" fn(*const c_void, *const c_char) -> usize,
        integer_field: unsafe extern "C" fn(*const c_void, *const c_char, *mut c_int) -> c_int,
        unref: unsafe extern "C" fn(*mut c_void),
        free: unsafe extern "C" fn(*mut c_void),
        clear_errors: unsafe extern "C" fn(),
    }

    static VIPS: OnceLock<Option<Vips>> = OnceLock::new();

    impl Vips {
        fn load() -> Option<Self> {
            // The library is optional and its symbols stay loaded for the worker process.
            let library = unsafe {
                libc::dlopen(c"libvips.so.42".as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL)
            };
            if library.is_null() {
                return None;
            }
            macro_rules! symbol {
                ($name:literal, $ty:ty) => {{
                    let address = unsafe { libc::dlsym(library, $name.as_ptr()) };
                    if address.is_null() {
                        unsafe { libc::dlclose(library) };
                        return None;
                    }
                    // The libvips 42 C ABI fixes the signature of each named symbol.
                    unsafe { std::mem::transmute::<*mut c_void, $ty>(address) }
                }};
            }
            let init = symbol!(c"vips_init", unsafe extern "C" fn(*const c_char) -> c_int);
            let vips = Self {
                new_image: symbol!(c"vips_image_new_from_buffer", NewImage),
                load_png: symbol!(c"vips_pngload_buffer", LoadImage),
                load_jpeg: symbol!(c"vips_jpegload_buffer", LoadImage),
                thumbnail: symbol!(c"vips_thumbnail_buffer", Thumbnail),
                save_png: symbol!(c"vips_pngsave_buffer", SavePng),
                width: symbol!(
                    c"vips_image_get_width",
                    unsafe extern "C" fn(*const c_void) -> c_int
                ),
                height: symbol!(
                    c"vips_image_get_height",
                    unsafe extern "C" fn(*const c_void) -> c_int
                ),
                pages: symbol!(
                    c"vips_image_get_n_pages",
                    unsafe extern "C" fn(*const c_void) -> c_int
                ),
                field_type: symbol!(
                    c"vips_image_get_typeof",
                    unsafe extern "C" fn(*const c_void, *const c_char) -> usize
                ),
                integer_field: symbol!(
                    c"vips_image_get_int",
                    unsafe extern "C" fn(*const c_void, *const c_char, *mut c_int) -> c_int
                ),
                unref: symbol!(c"g_object_unref", unsafe extern "C" fn(*mut c_void)),
                free: symbol!(c"g_free", unsafe extern "C" fn(*mut c_void)),
                clear_errors: symbol!(c"vips_error_clear", unsafe extern "C" fn()),
            };
            let disable_cache = symbol!(c"vips_cache_set_max", unsafe extern "C" fn(c_int));
            if unsafe { init(c"zulip-http".as_ptr()) } != 0 {
                unsafe { libc::dlclose(library) };
                return None;
            }
            unsafe { disable_cache(0) };
            Some(vips)
        }

        fn thumbnail_for(&self, data: &[u8], shape: Shape) -> Option<Vec<u8>> {
            let mut result = ptr::null_mut();
            // Variadic arguments are key/value pairs terminated by a null C string.
            let status = match shape {
                Shape::Square(side) => unsafe {
                    (self.thumbnail)(
                        data.as_ptr().cast(),
                        data.len(),
                        &mut result,
                        side,
                        c"height".as_ptr(),
                        side,
                        c"crop".as_ptr(),
                        1 as c_int,
                        ptr::null::<c_char>(),
                    )
                },
                Shape::FitDown { width, height } => unsafe {
                    (self.thumbnail)(
                        data.as_ptr().cast(),
                        data.len(),
                        &mut result,
                        width,
                        c"height".as_ptr(),
                        height,
                        c"size".as_ptr(),
                        2 as c_int,
                        ptr::null::<c_char>(),
                    )
                },
            };
            let image = Image::new(result, self)?;
            if status != 0 {
                return None;
            }
            let mut bytes = ptr::null_mut();
            let mut size = 0;
            // The encoder allocates the returned buffer with glib's allocator.
            let status = unsafe {
                (self.save_png)(image.value, &mut bytes, &mut size, ptr::null::<c_char>())
            };
            if bytes.is_null() {
                return None;
            }
            let output = if status == 0 {
                // libvips owns and supplies a valid allocation of exactly size bytes.
                Some(unsafe { std::slice::from_raw_parts(bytes.cast::<u8>(), size) }.to_vec())
            } else {
                None
            };
            unsafe { (self.free)(bytes) };
            output
        }
    }

    struct Image<'a> {
        vips: &'a Vips,
        value: *mut c_void,
    }

    impl<'a> Image<'a> {
        fn new(value: *mut c_void, vips: &'a Vips) -> Option<Self> {
            if value.is_null() {
                unsafe { (vips.clear_errors)() };
                return None;
            }
            Some(Self { vips, value })
        }
    }

    impl Drop for Image<'_> {
        fn drop(&mut self) {
            unsafe {
                (self.vips.unref)(self.value);
                (self.vips.clear_errors)();
            }
        }
    }

    pub(super) fn available() -> bool {
        VIPS.get_or_init(Vips::load).is_some()
    }

    pub(super) fn attachment_dimensions(data: &[u8], kind: AttachmentImage) -> Option<[i32; 2]> {
        let vips = VIPS.get_or_init(Vips::load).as_ref()?;
        let mut value = ptr::null_mut();
        let load = match kind {
            AttachmentImage::Png => vips.load_png,
            AttachmentImage::Jpeg => vips.load_jpeg,
        };
        // Select a specific loader and keep the borrowed buffer alive for the image.
        let result = unsafe {
            load(
                data.as_ptr().cast(),
                data.len(),
                &mut value,
                ptr::null::<c_char>(),
            )
        };
        let original = Image::new(value, vips)?;
        if result != 0 {
            return None;
        }
        let (width, height, pages, orientation) = unsafe {
            (
                (vips.width)(original.value),
                (vips.height)(original.value),
                (vips.pages)(original.value),
                (vips.field_type)(original.value, c"orientation".as_ptr()),
            )
        };
        if width <= 0 || height <= 0 || pages != 1 || width as u64 * height as u64 > MAX_PIXELS {
            return None;
        }
        let mut rotation = 0;
        if orientation != 0
            && unsafe {
                (vips.integer_field)(original.value, c"orientation".as_ptr(), &mut rotation)
            } != 0
        {
            return None;
        }
        Some(if (5..=8).contains(&rotation) {
            [height, width]
        } else {
            [width, height]
        })
    }

    pub(super) fn render<const N: usize>(data: &[u8], shapes: [Shape; N]) -> Option<[Vec<u8>; N]> {
        if !data.starts_with(b"\x89PNG\r\n\x1a\n") {
            return None;
        }
        let vips = VIPS.get_or_init(Vips::load).as_ref()?;
        // The input remains borrowed for the lifetime of the libvips image.
        let original = Image::new(
            unsafe {
                (vips.new_image)(
                    data.as_ptr().cast(),
                    data.len(),
                    c"".as_ptr(),
                    ptr::null::<c_char>(),
                )
            },
            vips,
        )?;
        let [width, height, pages] = unsafe {
            [
                (vips.width)(original.value),
                (vips.height)(original.value),
                (vips.pages)(original.value),
            ]
        };
        if width <= 0 || height <= 0 || pages != 1 || width as u64 * height as u64 > MAX_PIXELS {
            return None;
        }
        let images = shapes
            .into_iter()
            .map(|shape| vips.thumbnail_for(data, shape))
            .collect::<Option<Vec<_>>>()?;
        images.try_into().ok()
    }
}

pub(super) fn attachment_dimensions(data: &[u8], kind: AttachmentImage) -> Option<[i32; 2]> {
    #[cfg(unix)]
    return linux::attachment_dimensions(data, kind);
    #[cfg(not(unix))]
    {
        let _ = (data, kind);
        None
    }
}

pub(super) fn render<const N: usize>(data: &[u8], shapes: [Shape; N]) -> Option<[Vec<u8>; N]> {
    #[cfg(unix)]
    return linux::render(data, shapes);
    #[cfg(not(unix))]
    {
        let _ = (data, shapes);
        None
    }
}

pub(super) fn available() -> bool {
    #[cfg(unix)]
    return linux::available();
    #[cfg(not(unix))]
    false
}
