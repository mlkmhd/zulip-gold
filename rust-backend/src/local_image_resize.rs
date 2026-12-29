#[derive(Clone, Copy)]
pub enum Shape {
    Square(i32),
    FitDown { width: i32, height: i32 },
}

pub enum EmojiStill {
    Unchanged,
    Rendered(Vec<u8>),
}

#[derive(Clone, Copy)]
pub enum AttachmentImage {
    Png,
    Jpeg,
    #[cfg(feature = "http")]
    Gif,
    #[cfg(feature = "http")]
    Webp,
    #[cfg(feature = "http")]
    Tiff,
    #[cfg(feature = "http")]
    Avif,
    #[cfg(feature = "http")]
    Heic,
}

#[cfg(feature = "http")]
impl AttachmentImage {
    pub(crate) fn from_mime(mime: &str) -> Option<Self> {
        match mime {
            "image/png" => Some(Self::Png),
            "image/jpeg" => Some(Self::Jpeg),
            "image/gif" => Some(Self::Gif),
            "image/webp" => Some(Self::Webp),
            "image/tiff" => Some(Self::Tiff),
            "image/avif" => Some(Self::Avif),
            "image/heic" => Some(Self::Heic),
            _ => None,
        }
    }

    pub(crate) fn needs_transcode(self) -> bool {
        matches!(self, Self::Tiff | Self::Heic)
    }

    pub(crate) fn matches(self, data: &[u8]) -> bool {
        match self {
            Self::Png => data.starts_with(b"\x89PNG\r\n\x1a\n"),
            Self::Jpeg => data.starts_with(b"\xff\xd8\xff"),
            Self::Gif => data.starts_with(b"GIF87a") || data.starts_with(b"GIF89a"),
            Self::Webp => data.starts_with(b"RIFF") && data.get(8..12) == Some(b"WEBP"),
            Self::Avif => has_heif_brand(data, &[*b"avif", *b"avis"]),
            Self::Heic => has_heif_brand(data, &HEIC_BRANDS),
            Self::Tiff => [b"II*\0", b"MM\0*", b"II+\0", b"MM\0+"]
                .into_iter()
                .any(|signature| data.starts_with(signature)),
        }
    }
}

#[cfg(any(feature = "http", feature = "database-admin"))]
const HEIC_BRANDS: [[u8; 4]; 8] = [
    *b"heic", *b"heix", *b"hevc", *b"hevx", *b"heim", *b"heis", *b"hevm", *b"hevs",
];

#[cfg(any(feature = "http", feature = "database-admin"))]
fn has_heif_brand(data: &[u8], brands: &[[u8; 4]]) -> bool {
    let Some(header) = data.first_chunk::<16>() else {
        return false;
    };
    if &header[4..8] != b"ftyp" {
        return false;
    }
    let size = u32::from_be_bytes(header[..4].try_into().expect("four-byte box size")) as usize;
    let Some(compatible) = data.get(16..size) else {
        return false;
    };
    let (compatible, _) = compatible.as_chunks::<4>();
    brands
        .iter()
        .any(|brand| &header[8..12] == brand || compatible.contains(brand))
}

#[cfg(feature = "database-admin")]
#[derive(Clone, Copy)]
pub enum LegacyEmojiFormat {
    Png,
    Jpeg,
    Gif,
    Webp,
    Avif,
}

#[cfg(feature = "database-admin")]
impl LegacyEmojiFormat {
    pub fn detect(data: &[u8]) -> Option<Self> {
        if data.starts_with(b"\x89PNG\r\n\x1a\n") {
            Some(Self::Png)
        } else if data.starts_with(b"\xff\xd8\xff") {
            Some(Self::Jpeg)
        } else if data.starts_with(b"GIF87a") || data.starts_with(b"GIF89a") {
            Some(Self::Gif)
        } else if data.starts_with(b"RIFF") && data.get(8..12) == Some(b"WEBP") {
            Some(Self::Webp)
        } else if has_heif_brand(data, &[*b"avif", *b"avis"])
            || data
                .get(4..12)
                .is_some_and(|header| matches!(header, b"ftypavif" | b"ftypavis"))
        {
            Some(Self::Avif)
        } else {
            None
        }
    }

    pub fn extension(self) -> &'static std::ffi::CStr {
        match self {
            Self::Png => c".png",
            Self::Jpeg => c".jpg",
            Self::Gif => c".gif",
            Self::Webp => c".webp",
            Self::Avif => c".avif",
        }
    }

    pub fn content_type(self) -> &'static str {
        match self {
            Self::Png => "image/png",
            Self::Jpeg => "image/jpeg",
            Self::Gif => "image/gif",
            Self::Webp => "image/webp",
            Self::Avif => "image/avif",
        }
    }
}

#[cfg(feature = "database-admin")]
pub struct LegacyEmoji {
    pub image: Vec<u8>,
    pub still: Option<Vec<u8>>,
}

pub(crate) struct AttachmentMetadata {
    pub dimensions: [i32; 2],
    pub frames: i32,
}

// Render local images with the same libvips operations as Django.
#[cfg(unix)]
mod linux {
    use super::{AttachmentImage, AttachmentMetadata, EmojiStill, Shape};
    #[cfg(feature = "database-admin")]
    use super::{LegacyEmoji, LegacyEmojiFormat};
    #[cfg(feature = "database-admin")]
    use std::{ffi::CString, fs::File, os::fd::AsRawFd, os::unix::fs::FileExt};
    use std::{
        ffi::{CStr, c_char, c_int, c_void},
        ptr,
        sync::OnceLock,
    };

    const MAX_PIXELS: u64 = 90_000_000;
    const MAX_ANIMATED_PIXELS: u64 = MAX_PIXELS / 3;
    type NewImage = unsafe extern "C" fn(*const c_void, usize, *const c_char, ...) -> *mut c_void;
    type LoadImage = unsafe extern "C" fn(*const c_void, usize, *mut *mut c_void, ...) -> c_int;
    type Thumbnail =
        unsafe extern "C" fn(*const c_void, usize, *mut *mut c_void, c_int, ...) -> c_int;
    type SaveBuffer = unsafe extern "C" fn(*mut c_void, *mut *mut c_void, *mut usize, ...) -> c_int;
    type Gravity =
        unsafe extern "C" fn(*mut c_void, *mut *mut c_void, c_int, c_int, c_int, ...) -> c_int;

    #[cfg(feature = "database-admin")]
    type SaveImage = unsafe extern "C" fn(
        *mut c_void,
        *const c_char,
        *mut *mut c_void,
        *mut usize,
        ...
    ) -> c_int;
    #[cfg(feature = "database-admin")]
    type ExtractArea = unsafe extern "C" fn(
        *mut c_void,
        *mut *mut c_void,
        c_int,
        c_int,
        c_int,
        c_int,
        ...
    ) -> c_int;
    #[cfg(feature = "database-admin")]
    type ArrayJoin = unsafe extern "C" fn(*mut *mut c_void, *mut *mut c_void, c_int, ...) -> c_int;

    #[cfg(feature = "database-admin")]
    type LoadFileImage = unsafe extern "C" fn(*const c_char, *mut *mut c_void, ...) -> c_int;

    #[cfg(feature = "database-admin")]
    struct ArchiveFileLoaders {
        png: Option<LoadFileImage>,
        jpeg: Option<LoadFileImage>,
        gif: Option<LoadFileImage>,
        webp: Option<LoadFileImage>,
        tiff: Option<LoadFileImage>,
        heif: Option<LoadFileImage>,
    }

    #[cfg(feature = "database-admin")]
    impl ArchiveFileLoaders {
        fn for_header(&self, header: &[u8]) -> Option<LoadFileImage> {
            match LegacyEmojiFormat::detect(header) {
                Some(LegacyEmojiFormat::Png) => self.png,
                Some(LegacyEmojiFormat::Jpeg) => self.jpeg,
                Some(LegacyEmojiFormat::Gif) => self.gif,
                Some(LegacyEmojiFormat::Webp) => self.webp,
                Some(LegacyEmojiFormat::Avif) => self.heif,
                None if [b"II*\0", b"MM\0*", b"II+\0", b"MM\0+"]
                    .iter()
                    .any(|signature| header.starts_with(*signature)) =>
                {
                    self.tiff
                }
                None if super::has_heif_brand(header, &super::HEIC_BRANDS) => self.heif,
                None => None,
            }
        }
    }

    struct Vips {
        find_buffer_loader: unsafe extern "C" fn(*const c_void, usize) -> *const c_char,
        new_image: NewImage,
        #[cfg(feature = "database-admin")]
        new_file_image: unsafe extern "C" fn(*const c_char, ...) -> *mut c_void,
        #[cfg(feature = "database-admin")]
        archive_file_loaders: ArchiveFileLoaders,
        load_png: LoadImage,
        load_jpeg: LoadImage,
        #[cfg(feature = "http")]
        load_gif: LoadImage,
        #[cfg(feature = "http")]
        load_webp: LoadImage,
        #[cfg(feature = "http")]
        load_tiff: LoadImage,
        #[cfg(feature = "http")]
        load_heif: LoadImage,
        thumbnail: Thumbnail,
        save_png: SaveBuffer,
        #[cfg(feature = "database-admin")]
        save_image: SaveImage,
        #[cfg(feature = "database-admin")]
        extract_area: ExtractArea,
        #[cfg(feature = "database-admin")]
        array_join: ArrayJoin,
        #[cfg(feature = "database-admin")]
        set_int: unsafe extern "C" fn(*mut c_void, *const c_char, c_int),
        #[cfg(feature = "http")]
        save_webp: SaveBuffer,
        has_alpha: unsafe extern "C" fn(*const c_void) -> c_int,
        add_alpha: unsafe extern "C" fn(*mut c_void, *mut *mut c_void, ...) -> c_int,
        gravity: Gravity,
        array_double: unsafe extern "C" fn(*const f64, c_int) -> *mut c_void,
        area_unref: unsafe extern "C" fn(*mut c_void),
        width: unsafe extern "C" fn(*const c_void) -> c_int,
        height: unsafe extern "C" fn(*const c_void) -> c_int,
        pages: unsafe extern "C" fn(*const c_void) -> c_int,
        #[cfg(any(feature = "http", feature = "database-admin"))]
        page_height: unsafe extern "C" fn(*const c_void) -> c_int,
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
                find_buffer_loader: symbol!(
                    c"vips_foreign_find_load_buffer",
                    unsafe extern "C" fn(*const c_void, usize) -> *const c_char
                ),
                new_image: symbol!(c"vips_image_new_from_buffer", NewImage),
                #[cfg(feature = "database-admin")]
                new_file_image: symbol!(
                    c"vips_image_new_from_file",
                    unsafe extern "C" fn(*const c_char, ...) -> *mut c_void
                ),
                #[cfg(feature = "database-admin")]
                archive_file_loaders: {
                    let file_loader = |name: &CStr| {
                        let pointer = unsafe { libc::dlsym(library, name.as_ptr()) };
                        if pointer.is_null() {
                            return None;
                        }
                        // Each selected raster file loader has the same libvips C signature.
                        Some(unsafe { std::mem::transmute::<*mut c_void, LoadFileImage>(pointer) })
                    };
                    ArchiveFileLoaders {
                        png: file_loader(c"vips_pngload"),
                        jpeg: file_loader(c"vips_jpegload"),
                        gif: file_loader(c"vips_gifload"),
                        webp: file_loader(c"vips_webpload"),
                        tiff: file_loader(c"vips_tiffload"),
                        heif: file_loader(c"vips_heifload"),
                    }
                },
                load_png: symbol!(c"vips_pngload_buffer", LoadImage),
                load_jpeg: symbol!(c"vips_jpegload_buffer", LoadImage),
                #[cfg(feature = "http")]
                load_gif: symbol!(c"vips_gifload_buffer", LoadImage),
                #[cfg(feature = "http")]
                load_webp: symbol!(c"vips_webpload_buffer", LoadImage),
                #[cfg(feature = "http")]
                load_tiff: symbol!(c"vips_tiffload_buffer", LoadImage),
                #[cfg(feature = "http")]
                load_heif: symbol!(c"vips_heifload_buffer", LoadImage),
                thumbnail: symbol!(c"vips_thumbnail_buffer", Thumbnail),
                save_png: symbol!(c"vips_pngsave_buffer", SaveBuffer),
                #[cfg(feature = "database-admin")]
                save_image: symbol!(c"vips_image_write_to_buffer", SaveImage),
                #[cfg(feature = "database-admin")]
                extract_area: symbol!(c"vips_extract_area", ExtractArea),
                #[cfg(feature = "database-admin")]
                array_join: symbol!(c"vips_arrayjoin", ArrayJoin),
                #[cfg(feature = "database-admin")]
                set_int: symbol!(
                    c"vips_image_set_int",
                    unsafe extern "C" fn(*mut c_void, *const c_char, c_int)
                ),
                #[cfg(feature = "http")]
                save_webp: symbol!(c"vips_webpsave_buffer", SaveBuffer),
                has_alpha: symbol!(
                    c"vips_image_hasalpha",
                    unsafe extern "C" fn(*const c_void) -> c_int
                ),
                add_alpha: symbol!(
                    c"vips_addalpha",
                    unsafe extern "C" fn(*mut c_void, *mut *mut c_void, ...) -> c_int
                ),
                gravity: symbol!(c"vips_gravity", Gravity),
                array_double: symbol!(
                    c"vips_array_double_new",
                    unsafe extern "C" fn(*const f64, c_int) -> *mut c_void
                ),
                area_unref: symbol!(c"vips_area_unref", unsafe extern "C" fn(*mut c_void)),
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
                #[cfg(any(feature = "http", feature = "database-admin"))]
                page_height: symbol!(
                    c"vips_image_get_page_height",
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
            if unsafe { init(c"zulip-native".as_ptr()) } != 0 {
                unsafe { libc::dlclose(library) };
                return None;
            }
            unsafe { disable_cache(0) };
            Some(vips)
        }

        fn matches_decoder(&self, data: &[u8], kind: AttachmentImage) -> bool {
            let expected = match kind {
                AttachmentImage::Png => c"VipsForeignLoadPngBuffer",
                AttachmentImage::Jpeg => c"VipsForeignLoadJpegBuffer",
                #[cfg(feature = "http")]
                AttachmentImage::Gif => c"VipsForeignLoadNsgifBuffer",
                #[cfg(feature = "http")]
                AttachmentImage::Webp => c"VipsForeignLoadWebpBuffer",
                #[cfg(feature = "http")]
                AttachmentImage::Tiff => c"VipsForeignLoadTiffBuffer",
                #[cfg(feature = "http")]
                AttachmentImage::Avif | AttachmentImage::Heic => c"VipsForeignLoadHeifBuffer",
            };
            // The thumbnail operation detects the format again from the same buffer.
            let loader = unsafe { (self.find_buffer_loader)(data.as_ptr().cast(), data.len()) };
            if loader.is_null() {
                unsafe { (self.clear_errors)() };
                return false;
            }
            unsafe { CStr::from_ptr(loader) == expected }
        }

        fn thumbnail_for<'a>(
            &'a self,
            data: &'a [u8],
            shape: Shape,
            options: &CStr,
        ) -> Option<Image<'a>> {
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
                        c"option_string".as_ptr(),
                        options.as_ptr(),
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
                        c"option_string".as_ptr(),
                        options.as_ptr(),
                        ptr::null::<c_char>(),
                    )
                },
            };
            let image = Image::new(result, self)?;
            if status != 0 {
                return None;
            }
            Some(image)
        }

        fn png(&self, image: &Image<'_>) -> Option<Vec<u8>> {
            self.encode(image, self.save_png)
        }

        fn encode(&self, image: &Image<'_>, save: SaveBuffer) -> Option<Vec<u8>> {
            let mut bytes = ptr::null_mut();
            let mut size = 0;
            // The encoder allocates the returned buffer with glib's allocator.
            let status = unsafe { save(image.value, &mut bytes, &mut size, ptr::null::<c_char>()) };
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

    pub(super) fn attachment_metadata(
        data: &[u8],
        kind: AttachmentImage,
    ) -> Option<AttachmentMetadata> {
        let vips = VIPS.get_or_init(Vips::load).as_ref()?;
        let mut value = ptr::null_mut();
        let load = match kind {
            AttachmentImage::Png => vips.load_png,
            AttachmentImage::Jpeg => vips.load_jpeg,
            #[cfg(feature = "http")]
            AttachmentImage::Gif => vips.load_gif,
            #[cfg(feature = "http")]
            AttachmentImage::Webp => vips.load_webp,
            #[cfg(feature = "http")]
            AttachmentImage::Tiff => vips.load_tiff,
            #[cfg(feature = "http")]
            AttachmentImage::Avif | AttachmentImage::Heic => vips.load_heif,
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
        thumbnail_metadata(&original)
    }

    fn thumbnail_metadata(original: &Image<'_>) -> Option<AttachmentMetadata> {
        let metadata = image_metadata(original)?;
        let [width, height] = metadata.dimensions;
        let pages = metadata.frames;
        let pixels = width as u64 * height as u64;
        if (pages == 1 && pixels > MAX_PIXELS)
            || (pages > 1 && pixels > MAX_ANIMATED_PIXELS / pages.min(3) as u64)
        {
            return None;
        }
        Some(metadata)
    }

    #[cfg(feature = "database-admin")]
    fn opened_file_name(file: &File) -> Option<CString> {
        #[cfg(target_os = "linux")]
        let descriptor_dir = "/proc/self/fd";
        #[cfg(not(target_os = "linux"))]
        let descriptor_dir = "/dev/fd";
        CString::new(format!("{descriptor_dir}/{}", file.as_raw_fd())).ok()
    }

    #[cfg(feature = "database-admin")]
    pub(super) fn archive_attachment_metadata(file: &File) -> Option<AttachmentMetadata> {
        let vips = VIPS.get_or_init(Vips::load).as_ref()?;
        let mut header = [0; 1024];
        let length = file.read_at(&mut header, 0).ok()?;
        let load = vips.archive_file_loaders.for_header(&header[..length])?;
        let name = opened_file_name(file)?;
        let mut value = ptr::null_mut();
        // Read the header sequentially with the approved raster decoder.
        // The file descriptor refers to the verified staged file.
        let status = unsafe {
            load(
                name.as_ptr(),
                &mut value,
                c"access".as_ptr(),
                1 as c_int,
                ptr::null::<c_char>(),
            )
        };
        let image = Image::new(value, vips)?;
        if status != 0 {
            return None;
        }
        thumbnail_metadata(&image)
    }

    #[cfg(feature = "database-admin")]
    pub(super) fn stored_attachment_metadata(file: &File) -> Option<AttachmentMetadata> {
        let vips = VIPS.get_or_init(Vips::load).as_ref()?;
        let name = opened_file_name(file)?;
        // Read headers through the already opened file using VIPS_ACCESS_SEQUENTIAL.
        let value = unsafe {
            (vips.new_file_image)(name.as_ptr(), c"access".as_ptr(), 1, ptr::null::<c_char>())
        };
        image_metadata(&Image::new(value, vips)?)
    }

    fn image_metadata(original: &Image<'_>) -> Option<AttachmentMetadata> {
        let vips = original.vips;
        let (width, height, pages, orientation) = unsafe {
            (
                (vips.width)(original.value),
                (vips.height)(original.value),
                (vips.pages)(original.value),
                (vips.field_type)(original.value, c"orientation".as_ptr()),
            )
        };
        if width <= 0 || height <= 0 || pages <= 0 {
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
        Some(AttachmentMetadata {
            dimensions: if (5..=8).contains(&rotation) {
                [height, width]
            } else {
                [width, height]
            },
            frames: pages,
        })
    }

    pub(super) fn render<const N: usize>(data: &[u8], shapes: [Shape; N]) -> Option<[Vec<u8>; N]> {
        if !data.starts_with(b"\x89PNG\r\n\x1a\n") {
            return None;
        }
        resize(data, shapes, Some(AttachmentImage::Png))
    }

    pub(super) fn resize<const N: usize>(
        data: &[u8],
        shapes: [Shape; N],
        uploaded_kind: Option<AttachmentImage>,
    ) -> Option<[Vec<u8>; N]> {
        let vips = VIPS.get_or_init(Vips::load).as_ref()?;
        if uploaded_kind.is_some_and(|kind| !vips.matches_decoder(data, kind)) {
            return None;
        }
        let [_, _, pages] = dimensions(vips, data)?;
        if uploaded_kind.is_some() && pages != 1 {
            return None;
        }
        let images = shapes
            .into_iter()
            .map(|shape| vips.png(&vips.thumbnail_for(data, shape, c"")?))
            .collect::<Option<Vec<_>>>()?;
        images.try_into().ok()
    }

    #[cfg(feature = "http")]
    pub(super) fn attachment_webp(
        data: &[u8],
        kind: AttachmentImage,
        width: i32,
        height: i32,
        animated: bool,
    ) -> Option<(Vec<u8>, [i32; 2])> {
        let vips = VIPS.get_or_init(Vips::load).as_ref()?;
        if !kind.matches(data) || !vips.matches_decoder(data, kind) {
            return None;
        }
        let metadata = attachment_metadata(data, kind)?;
        let [original_width, original_height] = metadata.dimensions;
        let pixels = original_width as u64 * original_height as u64;
        let cap = MAX_ANIMATED_PIXELS / pixels;
        let truncated;
        let options = match (metadata.frames, animated) {
            (1, _) => c"",
            (_, false) => c"n=1",
            (frames, true) if (frames as u64) < cap => c"n=-1",
            (_, true) => {
                truncated = std::ffi::CString::new(format!("n={cap}")).ok()?;
                &truncated
            }
        };
        let image = vips.thumbnail_for(data, Shape::FitDown { width, height }, options)?;
        let dimensions = unsafe { [(vips.width)(image.value), (vips.page_height)(image.value)] };
        Some((vips.encode(&image, vips.save_webp)?, dimensions))
    }

    fn dimensions(vips: &Vips, data: &[u8]) -> Option<[i32; 3]> {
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
        if width <= 0 || height <= 0 || width as u64 * height as u64 > MAX_PIXELS {
            return None;
        }
        Some([width, height, pages])
    }

    #[cfg(feature = "database-admin")]
    pub(super) fn legacy_emoji(data: &[u8], format: LegacyEmojiFormat) -> Option<LegacyEmoji> {
        const SIDE: c_int = 64;
        const MAX_BYTES: usize = 128 * 1024 * 1024;
        if data.len() > MAX_BYTES {
            return None;
        }
        let vips = VIPS.get_or_init(Vips::load).as_ref()?;
        let [width, height, pages] = dimensions(vips, data)?;
        // Limit the decoded frame area before loading the animation.
        if pages <= 0 || u64::try_from(pages).ok()? * width as u64 * height as u64 > MAX_PIXELS {
            return None;
        }
        let first = vips.thumbnail_for(data, Shape::Square(SIDE), c"")?;
        if pages == 1 {
            return Some(LegacyEmoji {
                image: encode_legacy_emoji(vips, &first, format)?,
                still: None,
            });
        }
        let mut output = ptr::null_mut();
        let status = unsafe {
            (vips.thumbnail)(
                data.as_ptr().cast(),
                data.len(),
                &mut output,
                SIDE,
                c"height".as_ptr(),
                SIDE,
                c"option_string".as_ptr(),
                c"n=-1".as_ptr(),
                ptr::null::<c_char>(),
            )
        };
        let animation = Image::new(output, vips)?;
        if status != 0 {
            return None;
        }
        let padded = square_legacy_animation(&animation, SIDE)?;
        Some(LegacyEmoji {
            image: encode_legacy_emoji(vips, padded.as_ref().unwrap_or(&animation), format)?,
            still: Some(vips.png(&first)?),
        })
    }

    #[cfg(feature = "database-admin")]
    fn square_legacy_animation<'a>(image: &Image<'a>, side: c_int) -> Option<Option<Image<'a>>> {
        let vips = image.vips;
        let width = unsafe { (vips.width)(image.value) };
        let page_height = unsafe { (vips.page_height)(image.value) };
        if width == page_height {
            return Some(None);
        }
        let full_height = unsafe { (vips.height)(image.value) };
        if page_height <= 0 || full_height <= 0 || full_height % page_height != 0 {
            return None;
        }
        let alpha = if unsafe { (vips.has_alpha)(image.value) } == 0 {
            let mut output = ptr::null_mut();
            let status =
                unsafe { (vips.add_alpha)(image.value, &mut output, ptr::null::<c_char>()) };
            let output = Image::new(output, vips)?;
            if status != 0 {
                return None;
            }
            Some(output)
        } else {
            None
        };
        let image = alpha.as_ref().unwrap_or(image);
        let mut pages = Vec::new();
        for top in (0..full_height).step_by(page_height as usize) {
            let mut output = ptr::null_mut();
            let status = unsafe {
                (vips.extract_area)(
                    image.value,
                    &mut output,
                    0,
                    top,
                    width,
                    page_height,
                    ptr::null::<c_char>(),
                )
            };
            let page = Image::new(output, vips)?;
            if status != 0 {
                return None;
            }
            pages.push(pad_legacy_frame(vips, &page, side)?);
        }
        let mut frames: Vec<_> = pages.iter().map(|page| page.value).collect();
        let mut output = ptr::null_mut();
        let status = unsafe {
            (vips.array_join)(
                frames.as_mut_ptr(),
                &mut output,
                c_int::try_from(frames.len()).ok()?,
                c"across".as_ptr(),
                1 as c_int,
                ptr::null::<c_char>(),
            )
        };
        let output = Image::new(output, vips)?;
        if status != 0 {
            return None;
        }
        unsafe { (vips.set_int)(output.value, c"page-height".as_ptr(), side) };
        Some(Some(output))
    }

    #[cfg(feature = "database-admin")]
    fn pad_legacy_frame<'a>(vips: &'a Vips, page: &Image<'a>, side: c_int) -> Option<Image<'a>> {
        let background = [0.0; 4];
        let background = unsafe { (vips.array_double)(background.as_ptr(), 4) };
        if background.is_null() {
            return None;
        }
        let mut output = ptr::null_mut();
        let status = unsafe {
            let status = (vips.gravity)(
                page.value,
                &mut output,
                0 as c_int,
                side,
                side,
                c"extend".as_ptr(),
                5 as c_int,
                c"background".as_ptr(),
                background,
                ptr::null::<c_char>(),
            );
            (vips.area_unref)(background);
            status
        };
        let output = Image::new(output, vips)?;
        (status == 0).then_some(output)
    }

    #[cfg(feature = "database-admin")]
    fn encode_legacy_emoji(
        vips: &Vips,
        image: &Image<'_>,
        format: LegacyEmojiFormat,
    ) -> Option<Vec<u8>> {
        let mut bytes = ptr::null_mut();
        let mut size = 0;
        let status = unsafe {
            (vips.save_image)(
                image.value,
                format.extension().as_ptr(),
                &mut bytes,
                &mut size,
                ptr::null::<c_char>(),
            )
        };
        if bytes.is_null() {
            return None;
        }
        let output = (status == 0)
            .then(|| unsafe { std::slice::from_raw_parts(bytes.cast::<u8>(), size).to_vec() });
        unsafe { (vips.free)(bytes) };
        output
    }

    pub(super) fn emoji_still(data: &[u8], original: bool, animated: bool) -> Option<EmojiStill> {
        const SIZE: c_int = 64;
        const CENTRE: c_int = 0;
        const BACKGROUND: c_int = 5;
        let vips = VIPS.get_or_init(Vips::load).as_ref()?;
        let [width, height, pages] = dimensions(vips, data)?;
        if pages == 1 || (original && animated && width == height) {
            return Some(EmojiStill::Unchanged);
        }

        let mut result = ptr::null_mut();
        let status = unsafe {
            (vips.thumbnail)(
                data.as_ptr().cast(),
                data.len(),
                &mut result,
                SIZE,
                c"height".as_ptr(),
                SIZE,
                ptr::null::<c_char>(),
            )
        };
        let thumbnail = Image::new(result, vips)?;
        if status != 0 {
            return None;
        }
        if unsafe { (vips.width)(thumbnail.value) == (vips.height)(thumbnail.value) } {
            return vips.png(&thumbnail).map(EmojiStill::Rendered);
        }

        let with_alpha = if unsafe { (vips.has_alpha)(thumbnail.value) } == 0 {
            let mut result = ptr::null_mut();
            let status =
                unsafe { (vips.add_alpha)(thumbnail.value, &mut result, ptr::null::<c_char>()) };
            let image = Image::new(result, vips)?;
            if status != 0 {
                return None;
            }
            Some(image)
        } else {
            None
        };
        let thumbnail = with_alpha.as_ref().unwrap_or(&thumbnail);
        let background = [0.0; 4];
        let background = unsafe { (vips.array_double)(background.as_ptr(), 4) };
        if background.is_null() {
            return None;
        }
        let mut result = ptr::null_mut();
        let status = unsafe {
            let status = (vips.gravity)(
                thumbnail.value,
                &mut result,
                CENTRE,
                SIZE,
                SIZE,
                c"extend".as_ptr(),
                BACKGROUND,
                c"background".as_ptr(),
                background,
                ptr::null::<c_char>(),
            );
            (vips.area_unref)(background);
            status
        };
        let padded = Image::new(result, vips)?;
        if status != 0 {
            return None;
        }
        vips.png(&padded).map(EmojiStill::Rendered)
    }
}

#[cfg(all(unix, feature = "database-admin"))]
pub fn render_legacy_emoji(data: &[u8], format: LegacyEmojiFormat) -> Option<LegacyEmoji> {
    linux::legacy_emoji(data, format)
}

pub fn attachment_dimensions(data: &[u8], kind: AttachmentImage) -> Option<[i32; 2]> {
    #[cfg(unix)]
    return linux::attachment_metadata(data, kind)
        .filter(|metadata| metadata.frames == 1)
        .map(|metadata| metadata.dimensions);
    #[cfg(not(unix))]
    {
        let _ = (data, kind);
        None
    }
}

#[cfg(feature = "http")]
pub(crate) fn attachment_metadata(
    data: &[u8],
    kind: AttachmentImage,
) -> Option<AttachmentMetadata> {
    #[cfg(unix)]
    return linux::attachment_metadata(data, kind);
    #[cfg(not(unix))]
    {
        let _ = (data, kind);
        None
    }
}

#[cfg(all(unix, feature = "database-admin"))]
pub fn archive_attachment_metadata(
    file: &std::fs::File,
    content_type: &str,
) -> Option<([i32; 2], i32)> {
    if !matches!(
        content_type,
        "image/avif"
            | "image/gif"
            | "image/heic"
            | "image/jpeg"
            | "image/png"
            | "image/tiff"
            | "image/webp"
    ) {
        return None;
    }
    linux::archive_attachment_metadata(file).map(|metadata| (metadata.dimensions, metadata.frames))
}

#[cfg(all(unix, feature = "database-admin"))]
pub fn stored_attachment_metadata(file: &std::fs::File) -> Option<([i32; 2], i32)> {
    linux::stored_attachment_metadata(file).map(|metadata| (metadata.dimensions, metadata.frames))
}

pub fn render<const N: usize>(data: &[u8], shapes: [Shape; N]) -> Option<[Vec<u8>; N]> {
    #[cfg(unix)]
    return linux::render(data, shapes);
    #[cfg(not(unix))]
    {
        let _ = (data, shapes);
        None
    }
}

#[cfg(feature = "http")]
pub(crate) fn render_upload<const N: usize>(
    data: &[u8],
    shapes: [Shape; N],
) -> Option<[Vec<u8>; N]> {
    if data.starts_with(b"\xff\xd8\xff") {
        attachment_dimensions(data, AttachmentImage::Jpeg)?;
        #[cfg(unix)]
        return linux::resize(data, shapes, Some(AttachmentImage::Jpeg));
    }
    render(data, shapes)
}

#[cfg(feature = "http")]
pub(crate) fn attachment_webp(
    data: &[u8],
    kind: AttachmentImage,
    width: i32,
    height: i32,
    animated: bool,
) -> Option<(Vec<u8>, [i32; 2])> {
    #[cfg(unix)]
    return linux::attachment_webp(data, kind, width, height, animated);
    #[cfg(not(unix))]
    {
        let _ = (data, kind, width, height, animated);
        None
    }
}

pub fn available() -> bool {
    #[cfg(unix)]
    return linux::available();
    #[cfg(not(unix))]
    false
}

/// Render the default frame of an archived image as a PNG.
pub fn render_first_frame(data: &[u8], shape: Shape) -> Option<Vec<u8>> {
    #[cfg(unix)]
    return linux::resize(data, [shape], None).map(|[frame]| frame);
    #[cfg(not(unix))]
    {
        let _ = (data, shape);
        None
    }
}

/// Regenerate the padded first frame used by the legacy organization emoji layout.
pub fn emoji_still(data: &[u8], original: bool, animated: bool) -> Option<EmojiStill> {
    #[cfg(unix)]
    return linux::emoji_still(data, original, animated);
    #[cfg(not(unix))]
    {
        let _ = (data, original, animated);
        None
    }
}
