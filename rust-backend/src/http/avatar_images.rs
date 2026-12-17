// Render local PNG avatars with the same libvips operations as Django.
#[cfg(unix)]
mod linux {
    use std::{
        ffi::{c_char, c_int, c_void},
        ptr,
        sync::OnceLock,
    };

    const MAX_PIXELS: u64 = 90_000_000;
    type NewImage = unsafe extern "C" fn(*const c_void, usize, *const c_char, ...) -> *mut c_void;
    type Thumbnail =
        unsafe extern "C" fn(*const c_void, usize, *mut *mut c_void, c_int, ...) -> c_int;
    type SavePng = unsafe extern "C" fn(*mut c_void, *mut *mut c_void, *mut usize, ...) -> c_int;

    struct Vips {
        new_image: NewImage,
        thumbnail: Thumbnail,
        save_png: SavePng,
        width: unsafe extern "C" fn(*const c_void) -> c_int,
        height: unsafe extern "C" fn(*const c_void) -> c_int,
        pages: unsafe extern "C" fn(*const c_void) -> c_int,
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

        fn square(&self, data: &[u8], side: c_int) -> Option<Vec<u8>> {
            let mut result = ptr::null_mut();
            // Variadic arguments are key/value pairs terminated by a null C string.
            let status = unsafe {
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

    pub(super) fn render(data: &[u8]) -> Option<(Vec<u8>, Vec<u8>)> {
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
        Some((vips.square(data, 100)?, vips.square(data, 500)?))
    }
}

pub(super) fn render(data: &[u8]) -> Option<(Vec<u8>, Vec<u8>)> {
    #[cfg(unix)]
    return linux::render(data);
    #[cfg(not(unix))]
    {
        let _ = data;
        None
    }
}

pub(super) fn available() -> bool {
    #[cfg(unix)]
    return linux::available();
    #[cfg(not(unix))]
    false
}
