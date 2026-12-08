//! 从 Windows 加载界面字体并配置缺字回退。

use std::ffi::OsString;
use std::fs;
use std::os::windows::ffi::OsStringExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use eframe::egui::{FontData, FontDefinitions, FontFamily, epaint::text::VariationCoords};
use skrifa::{FontRef, MetadataProvider};
use windows::Win32::Graphics::DirectWrite::{
    DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_AXIS_VALUE, DWRITE_FONT_SIMULATIONS_NONE,
    DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT,
    DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWriteCreateFactory, IDWriteFactory,
    IDWriteFactory3, IDWriteFont, IDWriteFontCollection, IDWriteFontFace5,
    IDWriteLocalFontFileLoader,
};
use windows::Win32::System::SystemInformation::GetSystemWindowsDirectoryW;
use windows::core::{BOOL, Interface, PCWSTR, w};

const WESTERN: &[PCWSTR] = &[w!("Segoe UI Variable Text"), w!("Segoe UI")];
const CHINESE: &[PCWSTR] = &[w!("Microsoft YaHei UI")];
const MONOSPACE: &[PCWSTR] = &[w!("Cascadia Mono"), w!("Consolas")];
const WESTERN_REGULAR: &str = "西文";
const CHINESE_REGULAR: &str = "中文";
const WESTERN_SEMIBOLD: &str = "西文半粗体";
const CHINESE_SEMIBOLD: &str = "中文半粗体";
const MONOSPACE_REGULAR: &str = "等宽西文";
const NOTO: &str = "Noto Sans SC 子集";
pub(super) const SEMIBOLD_WEIGHT: f32 = DWRITE_FONT_WEIGHT_SEMI_BOLD.0 as f32;

pub(super) fn semibold_family() -> FontFamily {
    FontFamily::Name("界面半粗体".into())
}

struct SystemFont {
    bytes: Vec<u8>,
    index: u32,
    variations: VariationCoords,
}

// egui 会复制以 Vec 注册的字库。借用进程内的缓存可省下一份字体数据。
static SYSTEM_FONTS: OnceLock<Vec<(&str, SystemFont)>> = OnceLock::new();

pub(super) fn definitions() -> FontDefinitions {
    let mut fonts = FontDefinitions::default();
    for (name, font) in SYSTEM_FONTS.get_or_init(load_system_fonts) {
        let mut data = FontData::from_static(&font.bytes);
        data.index = font.index;
        data.tweak.coords.clone_from(&font.variations);
        fonts.font_data.insert((*name).to_owned(), Arc::new(data));
    }
    #[cfg(feature = "embed-font")]
    fonts.font_data.insert(
        NOTO.to_owned(),
        Arc::new(FontData::from_static(include_bytes!(
            "../../assets/font_subset.ttf"
        ))),
    );

    let available = |names: &[&str]| {
        names
            .iter()
            .filter(|&&name| fonts.font_data.contains_key(name))
            .map(|&name| name.to_owned())
            .collect::<Vec<_>>()
    };
    let proportional = fonts.families.entry(FontFamily::Proportional).or_default();
    let mut semibold = available(&[
        WESTERN_SEMIBOLD,
        CHINESE_SEMIBOLD,
        NOTO,
        WESTERN_REGULAR,
        CHINESE_REGULAR,
    ]);
    semibold.extend_from_slice(proportional);
    proportional.splice(..0, available(&[WESTERN_REGULAR, CHINESE_REGULAR, NOTO]));
    fonts.families.insert(semibold_family(), semibold);

    let monospace = fonts.families.entry(FontFamily::Monospace).or_default();
    monospace.splice(..0, available(&[MONOSPACE_REGULAR]));
    // 将含西文字形的中文字体放在 Hack 等内置字体之后，保留西文等宽。
    monospace.extend(available(&[CHINESE_REGULAR, NOTO]));
    fonts
}

fn load_system_fonts() -> Vec<(&'static str, SystemFont)> {
    let Some((directory, collection)) = system_collection() else {
        return Vec::new();
    };
    [
        (WESTERN_REGULAR, WESTERN, DWRITE_FONT_WEIGHT_NORMAL),
        (CHINESE_REGULAR, CHINESE, DWRITE_FONT_WEIGHT_NORMAL),
        (WESTERN_SEMIBOLD, WESTERN, DWRITE_FONT_WEIGHT_SEMI_BOLD),
        (CHINESE_SEMIBOLD, CHINESE, DWRITE_FONT_WEIGHT_SEMI_BOLD),
        (MONOSPACE_REGULAR, MONOSPACE, DWRITE_FONT_WEIGHT_NORMAL),
    ]
    .into_iter()
    .filter_map(|(name, families, weight)| {
        let face = families
            .iter()
            .find_map(|&family| load_family(&directory, &collection, family, weight))?;
        Some((name, face))
    })
    .collect()
}

fn system_collection() -> Option<(PathBuf, IDWriteFontCollection)> {
    let mut buffer = [0; 260];
    // SAFETY: Windows 只写入有效的可变缓冲区。
    let len = unsafe { GetSystemWindowsDirectoryW(Some(&mut buffer)) } as usize;
    if len == 0 || len >= buffer.len() {
        return None;
    }
    let directory = PathBuf::from(OsString::from_wide(&buffer[..len])).join("Fonts");
    let directory = fs::canonicalize(directory).ok()?;

    // SAFETY: 请求的接口与返回类型一致，集合写入有效的输出参数。
    let collection = unsafe {
        let factory: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED).ok()?;
        let local = factory.cast::<IDWriteFactory3>().ok().and_then(|factory| {
            let mut collection = None;
            factory
                .GetSystemFontCollection(false, &mut collection, false)
                .ok()?;
            collection.map(Into::into)
        });
        local.or_else(|| {
            let mut collection = None;
            factory
                .GetSystemFontCollection(&mut collection, false)
                .ok()?;
            collection
        })?
    };
    Some((directory, collection))
}

fn load_family(
    directory: &Path,
    collection: &IDWriteFontCollection,
    family: PCWSTR,
    weight: DWRITE_FONT_WEIGHT,
) -> Option<SystemFont> {
    // SAFETY: 字体家族名以 NUL 结尾，返回的索引由同一字体集合使用。
    let matches = unsafe {
        let mut index = 0;
        let mut exists = BOOL::default();
        collection
            .FindFamilyName(family, &mut index, &mut exists)
            .ok()?;
        if !exists.as_bool() {
            return None;
        }
        collection
            .GetFontFamily(index)
            .ok()?
            .GetMatchingFonts(weight, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL)
            .ok()?
    };

    // 同名字体可能由当前用户和 Windows 分别安装，逐项查找系统目录里的字面。
    // SAFETY: 索引来自该列表的长度，获取的字体接口持有各自的引用。
    unsafe {
        (0..matches.GetFontCount()).find_map(|index| {
            let font = matches.GetFont(index).ok()?;
            if font.GetWeight() != weight
                || font.GetStyle() != DWRITE_FONT_STYLE_NORMAL
                || font.GetSimulations() != DWRITE_FONT_SIMULATIONS_NONE
            {
                return None;
            }
            load_face(directory, &font)
        })
    }
}

fn load_face(directory: &Path, font: &IDWriteFont) -> Option<SystemFont> {
    // SAFETY: 先查询所需的文件数，按返回值提供缓冲区。读取路径时文件键仍由 file 持有。
    let (path, index, variations) = unsafe {
        let face = font.CreateFontFace().ok()?;
        let mut count = 0;
        face.GetFiles(&mut count, None).ok()?;
        if count != 1 {
            return None;
        }
        let mut file = None;
        face.GetFiles(&mut count, Some(&mut file)).ok()?;
        let file = file?;
        let loader = file
            .GetLoader()
            .ok()?
            .cast::<IDWriteLocalFontFileLoader>()
            .ok()?;
        let mut key = std::ptr::null_mut();
        let mut key_size = 0;
        file.GetReferenceKey(&mut key, &mut key_size).ok()?;
        let len = loader.GetFilePathLengthFromKey(key, key_size).ok()? as usize;
        let mut path = vec![0; len + 1];
        loader.GetFilePathFromKey(key, key_size, &mut path).ok()?;

        // Segoe UI Variable Text 的光学尺寸由 DirectWrite 选定的字面提供。
        let mut variations = VariationCoords::default();
        if let Ok(variable) = face.cast::<IDWriteFontFace5>()
            && variable.HasVariations().as_bool()
        {
            let mut axes =
                vec![DWRITE_FONT_AXIS_VALUE::default(); variable.GetFontAxisValueCount() as usize];
            if variable.GetFontAxisValues(&mut axes).is_ok() {
                for axis in axes {
                    let tag = axis.axisTag.0.to_le_bytes();
                    if tag == *b"wght" || tag == *b"opsz" {
                        variations.push(tag, axis.value);
                    }
                }
            }
        }
        (
            PathBuf::from(OsString::from_wide(&path[..len])),
            face.GetIndex(),
            variations,
        )
    };

    // 这个工具通常以管理员身份运行，字体只从 Windows 的字体目录读取。
    let path = fs::canonicalize(path).ok()?;
    if !path.starts_with(directory) {
        return None;
    }
    let bytes = fs::read(path).ok()?;
    let parsed = FontRef::from_index(&bytes, index).ok()?;
    parsed.outline_glyphs().format()?;

    Some(SystemFont {
        bytes,
        index,
        variations,
    })
}
