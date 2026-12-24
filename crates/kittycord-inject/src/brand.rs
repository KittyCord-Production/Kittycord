use std::borrow::Cow;
use std::ffi::OsString;
use std::path::Path;

use image::imageops::{self, FilterType};
use image::{DynamicImage, ImageResult, RgbaImage};

pub const ICON: &[u8] = include_bytes!("../../kittycord-loader/src/assets/kittycord.ico");
const MAX_NAME: usize = 64;

#[derive(Debug)]
pub struct Brand {
    pub name: Cow<'static, str>,
    pub image: Option<DynamicImage>,
}

impl Brand {
    pub fn new(name: &str, image: &Path) -> Result<Self, String> {
        let name = name.trim();
        if name.encode_utf16().count() > MAX_NAME || name.contains(char::is_control) {
            return Err(format!(
                "the name must be at most {MAX_NAME} characters, without control characters"
            ));
        }
        if cfg!(target_os = "macos") && (name.starts_with('.') || name.contains(['/', ':'])) {
            return Err("the name must not start with a dot or contain / or :".into());
        }
        Ok(Self {
            name: if name.is_empty() {
                "Kittycord".into()
            } else {
                name.to_owned().into()
            },
            image: if image.as_os_str().is_empty() {
                None
            } else {
                Some(open(image).map_err(|err| format!("could not use the image {}: {err}", image.display()))?)
            },
        })
    }

    pub fn from_args(args: &mut Vec<OsString>) -> Result<Option<Self>, String> {
        let (mut name, mut image) = (None, None);
        let mut at = 0;
        while let Some(arg) = args.get(at) {
            let text = arg.to_string_lossy().into_owned();
            let (flag, inline) = text
                .split_once('=')
                .map_or((text.as_str(), None), |(flag, value)| (flag, Some(value)));
            if !matches!(flag, "--name" | "--icon" | "--image") {
                at += 1;
                continue;
            }
            args.remove(at);
            let value = match inline {
                Some(value) => value.into(),
                None if at < args.len() => args.remove(at),
                None => return Err(format!("{flag} needs a value")),
            };
            if flag == "--name" {
                name = Some(value);
            } else {
                image = Some(value);
            }
        }
        if name.is_none() && image.is_none() {
            return Ok(None);
        }
        Self::new(
            &name.unwrap_or_default().to_string_lossy(),
            Path::new(&image.unwrap_or_default()),
        )
        .map(Some)
    }

    fn square(&self, size: u32) -> ImageResult<RgbaImage> {
        let scaled = match &self.image {
            Some(image) => image.resize(size, size, FilterType::Lanczos3),
            None => image::load_from_memory(ICON)?.resize(size, size, FilterType::Lanczos3),
        }
        .into_rgba8();
        let mut square = RgbaImage::new(size, size);
        let (x, y) = ((size - scaled.width()) / 2, (size - scaled.height()) / 2);
        imageops::replace(&mut square, &scaled, x.into(), y.into());
        Ok(square)
    }

    pub fn png(&self, size: u32) -> ImageResult<Vec<u8>> {
        let mut png = Vec::new();
        self.square(size)?
            .write_with_encoder(image::codecs::png::PngEncoder::new(&mut png))?;
        Ok(png)
    }

    #[cfg(any(windows, test))]
    pub fn ico(&self) -> ImageResult<Vec<u8>> {
        let mut entries = Vec::new();
        let mut images = Vec::new();
        for size in [16u32, 32, 48, 256] {
            let start = images.len();
            if size == 256 {
                images.extend(self.png(size)?);
            } else {
                // Uncompressed, so every image fills the Phoenix slot of its size exactly.
                for field in [40, size, size * 2, 1 | 32 << 16, 0, 0, 0, 0, 0, 0] {
                    images.extend(field.to_le_bytes());
                }
                for row in self.square(size)?.rows().rev() {
                    images.extend(row.flat_map(|pixel| [pixel[2], pixel[1], pixel[0], pixel[3]]));
                }
                images.resize(images.len() + (size.div_ceil(32) * 4 * size) as usize, 0);
            }
            entries.extend([size as u8, size as u8, 0, 0, 1, 0, 32, 0]);
            entries.extend(((images.len() - start) as u32).to_le_bytes());
            entries.extend((6 + 4 * 16 + start as u32).to_le_bytes());
        }
        Ok([&[0, 0, 1, 0, 4, 0], entries.as_slice(), images.as_slice()].concat())
    }

    #[cfg(any(target_os = "macos", test))]
    pub fn icns(&self) -> ImageResult<Vec<u8>> {
        let mut icns = b"icns\0\0\0\0".to_vec();
        for (kind, size) in [
            (b"ic11", 32),
            (b"ic12", 64),
            (b"ic07", 128),
            (b"ic08", 256),
            (b"ic09", 512),
            (b"ic10", 1024),
        ] {
            let png = self.png(size)?;
            icns.extend(kind);
            icns.extend((png.len() as u32 + 8).to_be_bytes());
            icns.extend(png);
        }
        let length = icns.len() as u32;
        icns[4..8].copy_from_slice(&length.to_be_bytes());
        Ok(icns)
    }
}

fn open(path: &Path) -> ImageResult<DynamicImage> {
    image::ImageReader::open(path)?.with_guessed_format()?.decode()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn noise(name: &str) -> std::path::PathBuf {
        let path = std::env::temp_dir().join(format!("kittycord-inject-{name}-{}.png", std::process::id()));
        let mut seed = 1u32;
        RgbaImage::from_fn(300, 200, |_, _| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            image::Rgba([(seed >> 24) as u8, (seed >> 16) as u8, (seed >> 8) as u8, 255])
        })
        .save(&path)
        .unwrap();
        path
    }

    fn args(args: &[&str]) -> Vec<OsString> {
        args.iter().map(OsString::from).collect()
    }

    #[test]
    fn any_image_becomes_an_ico_that_fits_the_phoenix_slots() {
        let path = noise("ico");
        let ico = Brand::new("", &path).unwrap().ico().unwrap();
        std::fs::remove_file(&path).unwrap();

        let lengths: Vec<_> = ico[6..6 + 4 * 16]
            .as_chunks::<16>()
            .0
            .iter()
            .map(|entry| u32::from_le_bytes(entry[8..12].try_into().unwrap()))
            .collect();
        assert_eq!(lengths[..3], [1128, 4264, 9640]);
        assert!(lengths[3] < 270_376 - 2048);
        assert_eq!(image::load_from_memory(&ico).unwrap().width(), 256);
    }

    #[test]
    fn an_icns_holds_a_png_of_every_size() {
        let brand = Brand::new("", Path::new("")).unwrap();
        let icns = brand.icns().unwrap();
        assert_eq!(icns[4..8], (icns.len() as u32).to_be_bytes());
        let mut at = 8;
        let mut sizes = Vec::new();
        while at < icns.len() {
            let length = u32::from_be_bytes(icns[at + 4..at + 8].try_into().unwrap()) as usize;
            sizes.push(image::load_from_memory(&icns[at + 8..at + length]).unwrap().width());
            at += length;
        }
        assert_eq!(sizes, [32, 64, 128, 256, 512, 1024]);
    }

    #[test]
    fn flags_are_taken_out_of_the_arguments() {
        let path = noise("flags");
        for flag in ["--icon", "--image"] {
            let mut given = args(&["--name", "My Chat", "app", flag, path.to_str().unwrap(), "--other"]);
            let brand = Brand::from_args(&mut given).unwrap().unwrap();
            assert_eq!(brand.name, "My Chat");
            assert!(brand.image.is_some());
            assert_eq!(given, args(&["app", "--other"]));
        }
        std::fs::remove_file(&path).unwrap();

        let mut given = args(&["--name=A=B"]);
        assert_eq!(Brand::from_args(&mut given).unwrap().unwrap().name, "A=B");
        assert!(Brand::from_args(&mut args(&["app", "--other"])).unwrap().is_none());
    }

    #[test]
    fn unusable_values_are_refused() {
        assert!(Brand::from_args(&mut args(&["--name"])).is_err());
        assert!(Brand::from_args(&mut args(&["--icon", "missing.png"])).is_err());
        assert!(Brand::new(&"a".repeat(MAX_NAME + 1), Path::new("")).is_err());
    }
}
