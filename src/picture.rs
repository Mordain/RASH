//! Still-image decoding for `rash.gfx`: the `image` crate first, then the
//! codecs installed in Windows (WIC).

use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader, RgbaImage};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

/// Larger images are reduced to this so that they fit in a GPU texture.
const MAX_TEXTURE_SIDE: u32 = 8192;

pub struct Picture {
    pub id: u64,
    /// Dimensions of the file, which may exceed those of `pixels`.
    pub width: u32,
    pub height: u32,
    pub pixels: RgbaImage,
    pub decoder: &'static str,
}

pub fn load(path: &Path) -> Result<Picture, String> {
    let (pixels, decoder) = match decode(path) {
        Ok(pixels) => (pixels, "built-in"),
        #[cfg(windows)]
        Err(error) => match wic::decode(path) {
            Ok(pixels) => (pixels, "Windows"),
            Err(_) => return Err(error),
        },
        #[cfg(not(windows))]
        Err(error) => return Err(error),
    };
    let (width, height) = pixels.dimensions();
    let pixels = if width.max(height) > MAX_TEXTURE_SIDE {
        DynamicImage::ImageRgba8(pixels)
            .thumbnail(MAX_TEXTURE_SIDE, MAX_TEXTURE_SIDE)
            .into_rgba8()
    } else {
        pixels
    };
    static NEXT_ID: AtomicU64 = AtomicU64::new(1);
    Ok(Picture {
        id: NEXT_ID.fetch_add(1, Ordering::Relaxed),
        width,
        height,
        pixels,
        decoder,
    })
}

fn decode(path: &Path) -> Result<RgbaImage, String> {
    let fail = |error: &dyn std::fmt::Display| error.to_string();
    let mut decoder = ImageReader::open(path)
        .and_then(ImageReader::with_guessed_format)
        .map_err(|error| fail(&error))?
        .into_decoder()
        .map_err(|error| fail(&error))?;
    let orientation = decoder.orientation().map_err(|error| fail(&error))?;
    let mut image = DynamicImage::from_decoder(decoder).map_err(|error| fail(&error))?;
    image.apply_orientation(orientation);
    Ok(image.into_rgba8())
}

/// File extensions read by the `image` crate.
pub fn builtin_extensions() -> Vec<String> {
    let mut extensions: Vec<String> = ImageFormat::all()
        .filter(ImageFormat::reading_enabled)
        .flat_map(|format| format.extensions_str().iter().copied())
        .map(str::to_string)
        .collect();
    extensions.sort();
    extensions.dedup();
    extensions
}

/// File extensions read by the codecs installed in the operating system.
pub fn system_extensions() -> Vec<String> {
    #[cfg(windows)]
    return wic::extensions().unwrap_or_default();
    #[cfg(not(windows))]
    Vec::new()
}

#[cfg(windows)]
mod wic {
    use image::RgbaImage;
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;
    use windows::core::{Interface, PCWSTR};
    use windows::Win32::Foundation::GENERIC_READ;
    use windows::Win32::Graphics::Imaging::{
        CLSID_WICImagingFactory, GUID_WICPixelFormat32bppRGBA, IWICBitmapDecoderInfo,
        IWICImagingFactory, WICBitmapDitherTypeNone, WICBitmapPaletteTypeCustom,
        WICComponentEnumerateDefault, WICDecodeMetadataCacheOnDemand, WICDecoder,
    };
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER,
        COINIT_APARTMENTTHREADED,
    };

    /// Balances a successful COM initialization; must outlive every COM object.
    struct Com(bool);

    impl Com {
        fn new() -> Self {
            Self(unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_ok())
        }
    }

    impl Drop for Com {
        fn drop(&mut self) {
            if self.0 {
                unsafe { CoUninitialize() };
            }
        }
    }

    fn factory() -> windows::core::Result<IWICImagingFactory> {
        unsafe { CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER) }
    }

    pub fn decode(path: &Path) -> Result<RgbaImage, String> {
        let path = std::path::absolute(path).map_err(|error| error.to_string())?;
        let path: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
        let _com = Com::new();
        let read = || -> windows::core::Result<Option<RgbaImage>> {
            let factory = factory()?;
            unsafe {
                let decoder = factory.CreateDecoderFromFilename(
                    PCWSTR(path.as_ptr()),
                    None,
                    GENERIC_READ,
                    WICDecodeMetadataCacheOnDemand,
                )?;
                let frame = decoder.GetFrame(0)?;
                let converter = factory.CreateFormatConverter()?;
                converter.Initialize(
                    &frame,
                    &GUID_WICPixelFormat32bppRGBA,
                    WICBitmapDitherTypeNone,
                    None,
                    0.0,
                    WICBitmapPaletteTypeCustom,
                )?;
                let (mut width, mut height) = (0, 0);
                converter.GetSize(&mut width, &mut height)?;
                let bytes = u64::from(width) * u64::from(height) * 4;
                if bytes == 0 || bytes > 1 << 30 {
                    return Ok(None);
                }
                let mut pixels = vec![0; bytes as usize];
                converter.CopyPixels(std::ptr::null(), width * 4, &mut pixels)?;
                Ok(RgbaImage::from_raw(width, height, pixels))
            }
        };
        read()
            .map_err(|error| error.message())?
            .ok_or_else(|| "unsupported image dimensions".into())
    }

    pub fn extensions() -> windows::core::Result<Vec<String>> {
        let _com = Com::new();
        let mut extensions = Vec::new();
        {
            let enumerator = unsafe {
                factory()?.CreateComponentEnumerator(
                    WICDecoder.0 as u32,
                    WICComponentEnumerateDefault.0 as u32,
                )?
            };
            loop {
                let mut component = [None];
                let mut fetched = 0;
                let _ = unsafe { enumerator.Next(&mut component, Some(&mut fetched)) };
                let Some(component) = component[0].take() else {
                    break;
                };
                let info: IWICBitmapDecoderInfo = component.cast()?;
                let mut list = [0; 1024];
                let mut length = 0;
                if unsafe { info.GetFileExtensions(&mut list, &mut length) }.is_err() {
                    continue;
                }
                let list = String::from_utf16_lossy(&list);
                extensions.extend(
                    list.trim_end_matches('\0')
                        .split(',')
                        .map(|extension| extension.trim_start_matches('.').to_ascii_lowercase())
                        .filter(|extension| !extension.is_empty()),
                );
            }
        }
        extensions.sort();
        extensions.dedup();
        Ok(extensions)
    }
}
